//! Instruction costs: the `Clks` column of fullsnes's three GSU tables, Level 0.
//!
//! Source: fullsnes "SNES Cart GSU-n CPU MOV Opcodes", "... ALU Opcodes" and "... JMP and Prefix
//! Opcodes" give every row a `Clks` figure, and several rows give a range (`1-6` for GETB,
//! `1-48` for PLOT, and the pairs `4,8` / `5,9` / `1,2` / `2,3` for the multiplies). fullsnes does
//! not say what a range means; "SNES Cart GSU-n CPU Misc" only states the uncached costs
//! ("ROM Read: 5 cycles per byte at 21MHz, or 3 cycles per byte at 10MHz").
//!
//! **Level 0** (this file, and the one switch spec 2.5 asks for) charges every instruction the
//! lowest figure in its column: the fully buffered case, with no wait for an uncached fetch, for
//! the ROM read buffer, for the RAM write queue or for a plot. That is deliberately optimistic: a
//! GSU that finishes early draws a frame early, one that is late drops it, and neither changes
//! what is on the screen when the S-CPU reads the finished bitmap back. Level 1 adds the penalties
//! fullsnes names; it changes only this function.

use super::decode::Op;

/// The timing level the build runs. Level 1 is the follow-up (spec 7, Q1).
pub const LEVEL: u8 = 0;

/// GSU clocks one instruction takes at [`LEVEL`].
pub fn cycles(op: Op) -> u32 {
    // Level 1 would add the buffer, cache and pixel penalties here; until then the table below is
    // Level 0's and this guard keeps the constant honest.
    debug_assert_eq!(LEVEL, 0, "the table below is Level 0's");
    match op {
        // `Clks` 1: the one-clock ALU/MOV rows, the prefixes and the bitmap registers.
        Op::Stop
        | Op::Nop
        | Op::Cache
        | Op::Lsr
        | Op::Asr
        | Op::Rol
        | Op::Ror
        | Op::Not
        | Op::Swap
        | Op::Sex
        | Op::Lob
        | Op::Hib
        | Op::Merge
        | Op::Color
        | Op::Plot
        | Op::GetB
        | Op::GetC
        | Op::Stw
        | Op::Sbk
        | Op::Inc
        | Op::Dec
        | Op::AddR
        | Op::SubR
        | Op::AndR
        | Op::OrR
        | Op::MultR
        | Op::Move
        | Op::Moves
        | Op::With
        | Op::Alt1
        | Op::Alt2
        | Op::Alt3
        | Op::Jmp
        | Op::Loop
        | Op::Link => 1,
        // `Clks` 2: the immediate and paged rows, the branches, the byte moves and the stores
        // that carry an address.
        Op::Ibt
        | Op::GetBh
        | Op::GetBl
        | Op::GetBs
        | Op::Stb
        | Op::Ramb
        | Op::Romb
        | Op::Cmode
        | Op::AddI
        | Op::AdcR
        | Op::AdcI
        | Op::SubI
        | Op::SbcR
        | Op::CmpR
        | Op::AndI
        | Op::BicR
        | Op::BicI
        | Op::OrI
        | Op::XorR
        | Op::XorI
        | Op::Div2
        | Op::MultI
        | Op::UmultR
        | Op::UmultI
        | Op::Ljmp
        | Op::Bra
        | Op::Bge
        | Op::Blt
        | Op::Bne
        | Op::Beq
        | Op::Bpl
        | Op::Bmi
        | Op::Bcc
        | Op::Bcs
        | Op::Bvc
        | Op::Bvs => 2,
        // `Clks` 3.
        Op::Iwt => 3,
        // `Clks` 3-8 and 4-9 take their minimum.
        Op::Sms => 3,
        Op::Sm => 4,
        // The multiplies are given as a standard/high-speed pair; Level 0 takes the lower one.
        Op::Fmult => 4,
        Op::Lmult => 5,
        Op::Ldb => 6,
        Op::Ldw => 7,
        Op::Lms => 10,
        Op::Lm => 11,
        Op::Rpix => 20,
        Op::Invalid => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::ROWS;
    use super::*;

    #[test]
    fn every_row_costs_at_least_one_clock() {
        assert_eq!(LEVEL, 0, "Level 1 is a follow-up (spec 7, Q1)");
        for row in ROWS {
            let cost = cycles(row.op);
            assert!(cost >= 1, "{} costs no clock", row.mnemonic);
            assert!(cost <= 20, "{} is the slowest row", row.mnemonic);
        }
        // The two figures the document states outright.
        assert_eq!(cycles(Op::Iwt), 3, "IWT is the only 3-clock row");
        assert_eq!(cycles(Op::Rpix), 20, "RPIX's minimum");
    }
}
