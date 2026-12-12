//! The coprocessor table: what a cartridge's `$FFD6` byte (subclassed by `$FFBF` where fullsnes
//! says so) says it carries. v1 runs three board kinds and refuses the rest
//! **by name**, which is a feature: a named refusal is better than a cartridge that runs wrong.
//!
//! Sources: fullsnes "Chipset (ROM/RAM information on cart) (FFD6h) (and some subclassed via
//! FFBFh)" for the byte table, and fullsnes "DSPn/ST010/ST011 Cartridge Header" for the two
//! families whose variant the header cannot carry.

/// The board a cartridge carries, from the `$FFD6` byte and its `$FFBF` subclass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chipset {
    Rom,
    RomRam,
    RomRamBattery,
    Dsp1,
    Dsp1B,
    Dsp2,
    Dsp3,
    Dsp4,
    Gsu1,
    Gsu2,
    Sa1,
    SdD1,
    Spc7110,
    Spc7110Rtc,
    Cx4,
    Obc1,
    St010,
    St011,
    Sgb,
    Satellaview,
    Unknown(u8),
}

impl Chipset {
    /// The chipset byte `$FFD6` (with `$FFBF` where fullsnes subclasses it) → the board's kind.
    ///
    /// The byte encodes a family and its RAM/battery flags, not one chip: fullsnes's pattern is
    /// `x3h` ROM+coprocessor, `x4h` +RAM, `x5h` +RAM+battery, `x6h` +battery, `x9h` +RTC, and the
    /// high nibble names the family (`0xh` DSP, `1xh` GSU, `2xh` OBC1, `3xh` SA-1, `4xh` S-DD1,
    /// `5xh` S-RTC, `Exh` Super Game Boy / Satellaview, `Fxh` custom via `$FFBF`). A refusal only
    /// needs the family's name, so the values below are the ones fullsnes says shipped.
    ///
    /// Two variant questions are not decidable from the header at all — fullsnes
    /// "DSPn/ST010/ST011 Cartridge Header": "The header [...] includes no info whether a DSPn game
    /// uses a DSP1, DSP2, DSP3, or DSP4, and no info if a ST010/ST011 game uses ST010 or ST011."
    /// Those families are refused under their first member's name; the other names stay in the
    /// enum for a future board database, and a GSU is refined by image size in
    /// [`Chipset::for_rom_size`]. `$FFBF` does name the ST01n part (`01h`/`02h`), so that pair is
    /// the exception.
    ///
    /// Every value this table does not name is `Unknown(byte)` and is refused with the byte
    /// printed, which is what `$55` (S-RTC, which the enum has no variant for) and `$F5.02`
    /// (ST018) get.
    pub fn from_byte(byte: u8, subtype: u8) -> Chipset {
        match byte {
            0x00 => Chipset::Rom,
            0x01 => Chipset::RomRam,
            0x02 => Chipset::RomRamBattery,
            // 0xh: DSP family. 03h DSP, 04h +RAM, 05h +RAM+battery, 06h +battery, 09h RTC-4513.
            0x03..=0x09 => Chipset::Dsp1,
            // 1xh: GSU family. 13h MarioChip1/expansion RAM, 14h +RAM, 15h +RAM+battery,
            // 1Ah GSU1+RAM+battery+fast (Stunt Race).
            0x13..=0x1A => Chipset::Gsu1,
            // 2xh: OBC1 family; 25h is the one fullsnes lists as produced.
            0x23 | 0x25 => Chipset::Obc1,
            // 3xh: SA-1 family; 32h, 34h and 35h shipped.
            0x32..=0x35 => Chipset::Sa1,
            // 4xh: S-DD1 family; 43h and 45h shipped.
            0x43..=0x45 => Chipset::SdD1,
            0xE3 => Chipset::Sgb,
            0xE5 => Chipset::Satellaview,
            // Fxh: the custom chips, "subclassed via [FFBFh]=xxh".
            0xF3 => match subtype {
                0x10 => Chipset::Cx4,
                _ => Chipset::Unknown(byte),
            },
            0xF5 => match subtype {
                0x00 => Chipset::Spc7110,
                _ => Chipset::Unknown(byte),
            },
            // The ST01n pair, which the header's subtype does separate: fullsnes "Seta
            // ST010/ST011 Chips" lists "F6h.01h ROM+Custom+Battery (ST010)" and
            // "F6h.02h ROM+Custom+Battery (ST011)".
            0xF6 => match subtype {
                0x01 => Chipset::St010,
                0x02 => Chipset::St011,
                _ => Chipset::Unknown(byte),
            },
            0xF9 => match subtype {
                0x00 => Chipset::Spc7110Rtc,
                _ => Chipset::Unknown(byte),
            },
            other => Chipset::Unknown(other),
        }
    }

    /// Names a GSU board from the image's size, the only place that fact exists.
    ///
    /// fullsnes's `$FFD6` table: "14h ROM+GSU+RAM ;\ROM size up to 1MByte → GSU1" and
    /// "15h ROM+GSU+RAM+Battery ;/ROM size above 1MByte → GSU2". The size is the padded image
    /// (`Cartridge::rom`), so a non-power-of-two image is judged as the hardware rounds it.
    pub fn for_rom_size(self, bytes: usize) -> Chipset {
        match self {
            Chipset::Gsu1 if bytes > 0x10_0000 => Chipset::Gsu2,
            other => other,
        }
    }

    /// The board's name, as the refusal message and the status bar print it (fullsnes's names).
    pub fn name(self) -> &'static str {
        match self {
            Chipset::Rom => "ROM",
            Chipset::RomRam => "ROM+RAM",
            Chipset::RomRamBattery => "ROM+RAM+battery",
            Chipset::Dsp1 => "DSP-1",
            Chipset::Dsp1B => "DSP-1B",
            Chipset::Dsp2 => "DSP-2",
            Chipset::Dsp3 => "DSP-3",
            Chipset::Dsp4 => "DSP-4",
            Chipset::Gsu1 => "SuperFX/GSU-1",
            Chipset::Gsu2 => "SuperFX/GSU-2",
            Chipset::Sa1 => "SA-1",
            Chipset::SdD1 => "S-DD1",
            Chipset::Spc7110 => "SPC7110",
            Chipset::Spc7110Rtc => "SPC7110+RTC",
            Chipset::Cx4 => "CX4",
            Chipset::Obc1 => "OBC1",
            Chipset::St010 => "ST010",
            Chipset::St011 => "ST011",
            Chipset::Sgb => "SGB",
            Chipset::Satellaview => "Satellaview",
            Chipset::Unknown(_) => "unknown",
        }
    }

    /// The board's family name, for a line whose value the header cannot narrow: every DSP board
    /// is `DSP-n` because "the header [...] includes no info whether a DSPn game uses a DSP1,
    /// DSP2, DSP3, or DSP4" (fullsnes "DSPn/ST010/ST011 Cartridge Header").
    pub fn family_name(self) -> &'static str {
        match self {
            Chipset::Dsp1 | Chipset::Dsp1B | Chipset::Dsp2 | Chipset::Dsp3 | Chipset::Dsp4 => {
                "DSP-n"
            }
            other => other.name(),
        }
    }

    /// True for the boards the core runs: the three plain ROM boards, the two Super FX ones, the
    /// SA-1, the OBC1, the S-DD1, both SPC7110 boards, the DSP-n family, which runs on firmware the
    /// user supplies, and the Satellaview, whose device is the board (spec 01 §2.5).
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            Chipset::Rom
                | Chipset::RomRam
                | Chipset::RomRamBattery
                | Chipset::Dsp1
                | Chipset::St010
                | Chipset::Gsu1
                | Chipset::Gsu2
                | Chipset::Sa1
                | Chipset::Obc1
                | Chipset::SdD1
                | Chipset::Spc7110
                | Chipset::Spc7110Rtc
                | Chipset::Cx4
                | Chipset::Satellaview
        )
    }

    /// The SRAM the board carries, in bytes, for the header's `$FFD8` size code.
    ///
    /// A chip that owns the RAM answers its own size and the header's byte is not consulted for
    /// it. The OBC1, S-DD1 and SPC7110 boards fix their own size (fullsnes "SNES Cart SPC7110 (Data
    /// Decompressor)": "ROM+Custom+RAM+Battery", 8 KiB); every other chipset is the header's size.
    pub fn ram_len(self, code: u8) -> usize {
        match self {
            // SA-1 boards may carry up to 2 MiB: `$FFD8` is `1<<N` KiB, capped at 11 (spec 02
            // §3.4). `$FFD6` is always `$00` on these images; the RAM size lives in `$FFD8`.
            Chipset::Sa1 if code != 0 => 1024usize << code.min(11),
            // fullsnes "SNES Cart OBC1 (OBJ Controller) (1 game)": "Two 1MB ROMs, MAD-1, OBC1,
            // CIC, 8K SRAM." The ports window reads and writes that 8 KiB, so the chip's size
            // decides, not `$FFD8`.
            Chipset::Obc1 => 8192,
            // The one S-DD1 board with RAM is SHVC-LN3B-01, 8 KiB of battery SRAM (fullsnes
            // "SNES Cart S-DD1 (Data Decompressor) PCBs"; spec 04 §2.7). The header's size code is
            // not trusted for it: the whole point of the row is the image that says otherwise.
            Chipset::SdD1 => 8 * 1024,
            Chipset::Spc7110 | Chipset::Spc7110Rtc => 8 * 1024,
            // The ST010's RAM "is contained in the ST01n chip" (fullsnes "SNES I/O Ports"), 2Kx16
            // read as 4Kx8, so it arrives whether or not `$FFD6`'s flag or `$FFD8`'s code say so
            // — the title's header carries `$FFD8 = 00` (spec 06 §2.1, §3.2).
            Chipset::St010 | Chipset::St011 => super::chip::st010::RAM_LEN,
            // A Satellaview board's memory is the device's four parts (spec 01 §2.3): the 32 KiB
            // SRAM at `$10-$17:5000` included. The plain board decode allocates nothing, so
            // there is no second copy and no `.srm` written from it (B3 makes the device's SRAM
            // the save).
            Chipset::Satellaview => 0,
            _ => super::ram_len_of(code),
        }
    }
}
