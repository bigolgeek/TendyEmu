//! The GSU instruction table: four pages of 256 first-bytes, one row per fullsnes table row.
//!
//! Source: fullsnes "SNES Cart GSU-n CPU MOV Opcodes", "SNES Cart GSU-n CPU ALU Opcodes" and
//! "SNES Cart GSU-n CPU JMP and Prefix Opcodes". [`ROWS`] is that document's table, row for row,
//! with its `n` ranges expanded into a base byte and a count, so a test can count the rows (83)
//! the same way the document's own summary does and the machine can still decode in one lookup.
//!
//! Page 0 is the unprefixed byte space, page 1 is `ALT1` (`3D xx`), page 2 `ALT2` (`3E xx`) and
//! page 3 `ALT3` (`3F xx`). A page that has no entry for a byte does not exist, and the CPU runs
//! the same byte one page down: `3F` -> `3D` -> unprefixed for `ALT3` (fullsnes: "ALT3 does
//! reportedly mirror to ALT1"), `3E` -> unprefixed for `ALT2`, and `3D` -> unprefixed for `ALT1`.
//!
//! `1n` and `Bn` on page 0 are the `TO`/`FROM` prefix bytes *and* the `MOVE`/`MOVES` opcodes; the
//! `B` flag set by a `WITH` decides which (fullsnes: "this causes any following 1nh/Bnh bytes to
//! act as MOVE/MOVES opcodes (rather than as TO/FROM prefixes)"). The table holds the `MOVE`
//! reading and the executor treats it as `TO` while `B = 0`.

/// One GSU opcode. The page-0 rows are the document's; `Move`/`Moves` are listed as their own
/// rows because the document lists them as their own rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    /// undefined on this page; the caller falls back a page
    Invalid,
    Stop,
    Nop,
    Cache,
    Bra,
    Bge,
    Blt,
    Bne,
    Beq,
    Bpl,
    Bmi,
    Bcc,
    Bcs,
    Bvc,
    Bvs,
    Move,
    Moves,
    With,
    Alt1,
    Alt2,
    Alt3,
    Ibt,
    Iwt,
    GetB,
    GetBh,
    GetBl,
    GetBs,
    Ldb,
    Ldw,
    Lm,
    Lms,
    Stb,
    Stw,
    Sm,
    Sms,
    Sbk,
    Ramb,
    Romb,
    Cmode,
    Color,
    GetC,
    Plot,
    Rpix,
    AddR,
    AddI,
    AdcR,
    AdcI,
    SubR,
    SubI,
    SbcR,
    CmpR,
    AndR,
    AndI,
    BicR,
    BicI,
    OrR,
    OrI,
    XorR,
    XorI,
    Not,
    Lsr,
    Asr,
    Rol,
    Ror,
    Div2,
    Inc,
    Dec,
    Swap,
    Sex,
    Lob,
    Hib,
    Merge,
    Fmult,
    Lmult,
    MultR,
    MultI,
    UmultR,
    UmultI,
    Jmp,
    Ljmp,
    Loop,
    Link,
}

/// One row of the document's table: a page, the first byte, how many bytes it covers and the
/// mnemonic, so a test can name a failing row.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub page: u8,
    pub base: u8,
    pub count: u8,
    pub op: Op,
    /// The document's own spelling, so a failing row names itself in a test.
    #[allow(dead_code)]
    pub mnemonic: &'static str,
}

const fn row(page: u8, base: u8, count: u8, op: Op, mnemonic: &'static str) -> Row {
    Row {
        page,
        base,
        count,
        op,
        mnemonic,
    }
}

/// fullsnes's three instruction tables, row for row: 24 MOV rows, 35 ALU rows and 24
/// jump/prefix rows.
pub const ROWS: [Row; 83] = [
    // "GSU MOV Opcodes (Register/Immediate)"
    row(0, 0x10, 16, Op::Move, "MOVE Rd,Rs"),
    row(0, 0xB0, 16, Op::Moves, "MOVES Rd,Rs"),
    row(0, 0xA0, 16, Op::Ibt, "IBT Rn,#pp"),
    row(0, 0xF0, 16, Op::Iwt, "IWT Rn,#yyxx"),
    // "GSU MOV Opcodes (Load BYTE from ROM)"
    row(0, 0xEF, 1, Op::GetB, "GETB"),
    row(1, 0xEF, 1, Op::GetBh, "GETBH"),
    row(2, 0xEF, 1, Op::GetBl, "GETBL"),
    row(3, 0xEF, 1, Op::GetBs, "GETBS"),
    // "GSU MOV Opcodes (Load/Store Byte/Word to/from RAM)"
    row(1, 0x40, 12, Op::Ldb, "LDB (Rn)"),
    row(0, 0x40, 12, Op::Ldw, "LDW (Rn)"),
    row(1, 0xF0, 16, Op::Lm, "LM Rn,(hilo)"),
    row(1, 0xA0, 16, Op::Lms, "LMS Rn,(yy)"),
    row(1, 0x30, 12, Op::Stb, "STB (Rn)"),
    row(0, 0x30, 12, Op::Stw, "STW (Rn)"),
    row(2, 0xF0, 16, Op::Sm, "SM (hilo),Rn"),
    row(2, 0xA0, 16, Op::Sms, "SMS (yy),Rn"),
    row(0, 0x90, 1, Op::Sbk, "SBK"),
    // "GSU ROM/RAM Banks"
    row(2, 0xDF, 1, Op::Ramb, "RAMB"),
    row(3, 0xDF, 1, Op::Romb, "ROMB"),
    // "GSU Bitmap Opcodes"
    row(1, 0x4E, 1, Op::Cmode, "CMODE"),
    row(0, 0x4E, 1, Op::Color, "COLOR"),
    row(0, 0xDF, 1, Op::GetC, "GETC"),
    row(0, 0x4C, 1, Op::Plot, "PLOT"),
    row(1, 0x4C, 1, Op::Rpix, "RPIX"),
    // "GSU ALU Opcodes"
    row(0, 0x50, 16, Op::AddR, "ADD Rn"),
    row(2, 0x50, 16, Op::AddI, "ADD #n"),
    row(1, 0x50, 16, Op::AdcR, "ADC Rn"),
    row(3, 0x50, 16, Op::AdcI, "ADC #n"),
    row(0, 0x60, 16, Op::SubR, "SUB Rn"),
    row(2, 0x60, 16, Op::SubI, "SUB #n"),
    row(1, 0x60, 16, Op::SbcR, "SBC Rn"),
    row(3, 0x60, 16, Op::CmpR, "CMP Rn"),
    row(0, 0x71, 15, Op::AndR, "AND Rn"),
    row(2, 0x71, 15, Op::AndI, "AND #n"),
    row(1, 0x71, 15, Op::BicR, "BIC Rn"),
    row(3, 0x71, 15, Op::BicI, "BIC #n"),
    row(0, 0xC1, 15, Op::OrR, "OR Rn"),
    row(2, 0xC1, 15, Op::OrI, "OR #n"),
    row(1, 0xC1, 15, Op::XorR, "XOR Rn"),
    row(3, 0xC1, 15, Op::XorI, "XOR #n"),
    row(0, 0x4F, 1, Op::Not, "NOT"),
    // "GSU Rotate/Shift/Inc/Dec Opcodes"
    row(0, 0x03, 1, Op::Lsr, "LSR"),
    row(0, 0x96, 1, Op::Asr, "ASR"),
    row(0, 0x04, 1, Op::Rol, "ROL"),
    row(0, 0x97, 1, Op::Ror, "ROR"),
    row(1, 0x96, 1, Op::Div2, "DIV2"),
    row(0, 0xD0, 15, Op::Inc, "INC Rn"),
    row(0, 0xE0, 15, Op::Dec, "DEC Rn"),
    // "GSU Byte Operations"
    row(0, 0x4D, 1, Op::Swap, "SWAP"),
    row(0, 0x95, 1, Op::Sex, "SEX"),
    row(0, 0x9E, 1, Op::Lob, "LOB"),
    row(0, 0xC0, 1, Op::Hib, "HIB"),
    row(0, 0x70, 1, Op::Merge, "MERGE"),
    // "GSU Multiply Opcodes"
    row(0, 0x9F, 1, Op::Fmult, "FMULT"),
    row(1, 0x9F, 1, Op::Lmult, "LMULT"),
    row(0, 0x80, 16, Op::MultR, "MULT Rn"),
    row(2, 0x80, 16, Op::MultI, "MULT #n"),
    row(1, 0x80, 16, Op::UmultR, "UMULT Rn"),
    row(3, 0x80, 16, Op::UmultI, "UMULT #n"),
    // "GSU Special Opcodes" and "GSU Jump Opcodes"
    row(0, 0x00, 1, Op::Stop, "STOP"),
    row(0, 0x01, 1, Op::Nop, "NOP"),
    row(0, 0x02, 1, Op::Cache, "CACHE"),
    row(0, 0x05, 1, Op::Bra, "BRA"),
    row(0, 0x06, 1, Op::Bge, "BGE"),
    row(0, 0x07, 1, Op::Blt, "BLT"),
    row(0, 0x08, 1, Op::Bne, "BNE"),
    row(0, 0x09, 1, Op::Beq, "BEQ"),
    row(0, 0x0A, 1, Op::Bpl, "BPL"),
    row(0, 0x0B, 1, Op::Bmi, "BMI"),
    row(0, 0x0C, 1, Op::Bcc, "BCC"),
    row(0, 0x0D, 1, Op::Bcs, "BCS"),
    row(0, 0x0E, 1, Op::Bvc, "BVC"),
    row(0, 0x0F, 1, Op::Bvs, "BVS"),
    row(0, 0x98, 6, Op::Jmp, "JMP Rn"),
    row(1, 0x98, 6, Op::Ljmp, "LJMP Rn"),
    row(0, 0x3C, 1, Op::Loop, "LOOP"),
    row(0, 0x91, 4, Op::Link, "LINK #n"),
    // "GSU Prefix Opcodes"
    row(0, 0x3D, 1, Op::Alt1, "ALT1"),
    row(0, 0x3E, 1, Op::Alt2, "ALT2"),
    row(0, 0x3F, 1, Op::Alt3, "ALT3"),
    // `1n`/`Bn` are both `TO`/`FROM` (document's prefix table) and `MOVE`/`MOVES` (document's MOV
    // table); one byte, one table entry, two rows in the document and so two rows here.
    row(0, 0x10, 16, Op::Move, "1n TO Rn"),
    row(0, 0xB0, 16, Op::Moves, "Bn FROM Rn"),
    row(0, 0x20, 16, Op::With, "WITH Rn"),
];

/// The four pages, built from [`ROWS`] at compile time.
pub const TABLE: [[Op; 256]; 4] = build();

const fn build() -> [[Op; 256]; 4] {
    let mut table = [[Op::Invalid; 256]; 4];
    let mut i = 0;
    while i < ROWS.len() {
        let r = ROWS[i];
        let mut n = 0;
        while n < r.count {
            table[r.page as usize][r.base as usize + n as usize] = r.op;
            n += 1;
        }
        i += 1;
    }
    table
}

/// The opcode byte `byte` on `page`, with the document's fallback a page down.
pub fn decode(page: u8, byte: u8) -> Op {
    let b = byte as usize;
    let direct = TABLE[page as usize & 3][b];
    if direct != Op::Invalid {
        return direct;
    }
    // `ALT3` mirrors to `ALT1` first, then to no prefix; `ALT2` and `ALT1` go straight down.
    if page == 3 {
        let alt1 = TABLE[1][b];
        if alt1 != Op::Invalid {
            return alt1;
        }
    }
    TABLE[0][b]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_the_document_s_rows() {
        // 24 MOV rows, 35 ALU rows, 24 jump/prefix rows (spec 3.1).
        assert_eq!(ROWS.len(), 83);
        assert_eq!(
            ROWS.iter().filter(|r| r.page == 0).count(),
            52,
            "page 0 carries most of the table; the pages above it are holes by design"
        );
        for row in ROWS {
            assert!(!row.mnemonic.is_empty(), "{row:?} names its opcode");
        }
    }

    #[test]
    fn every_unprefixed_byte_is_an_opcode() {
        // Page 0 is the full 256-byte space; page 1/2/3 are holes by design.
        let holes: Vec<u8> = (0..=255u8)
            .filter(|&b| decode(0, b) == Op::Invalid)
            .collect();
        assert!(holes.is_empty(), "undefined unprefixed bytes: {holes:02X?}");
    }

    #[test]
    fn alt3_falls_back_to_alt1_and_then_to_nothing() {
        assert_eq!(decode(3, 0x5F), Op::AdcI, "3F 5F is ADC #15");
        assert_eq!(decode(3, 0x41), Op::Ldb, "3F 41 mirrors 3D 41: LDB");
        assert_eq!(
            decode(2, 0x41),
            Op::Ldw,
            "3E has no LDB; it falls to 41: LDW"
        );
        assert_eq!(decode(2, 0x50), Op::AddI, "3E 5n is ADD #n");
        assert_eq!(
            decode(3, 0x96),
            Op::Div2,
            "3F 96 has no ALT3 row, so it mirrors 3D 96: DIV2"
        );
        assert_eq!(decode(3, 0x01), Op::Nop, "3F 01 falls through to NOP");
    }

    #[test]
    fn the_prefix_bytes_are_the_two_register_selectors() {
        assert_eq!(decode(0, 0x14), Op::Move, "1n is TO while B is clear");
        assert_eq!(decode(0, 0xB4), Op::Moves, "Bn is FROM while B is clear");
        assert_eq!(decode(0, 0x24), Op::With);
        assert_eq!(decode(0, 0x3D), Op::Alt1);
    }
}
