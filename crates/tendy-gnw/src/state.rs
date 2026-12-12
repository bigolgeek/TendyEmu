//! The bytes a Game & Watch save state carries (`03-game-and-watch.md` §8): one register block
//! shared by both MCUs, one nibble packing, and the frame `machine.rs` puts around a core's own
//! bytes.
//!
//! The register block is thirty-two bytes for both parts, so a state is read with one table. A
//! field a part does not have is zero:
//!
//! | bytes | field |
//! |-------|-------|
//! | 0-1   | `pc` |
//! | 2-3   | `prev_pc` |
//! | 4-5   | `op` |
//! | 6-7   | `prev_op` |
//! | 8     | `param` |
//! | 9     | `acc` |
//! | 10    | `bl` |
//! | 11    | `bm` |
//! | 12    | `bmask` |
//! | 13    | bit 0 `c`, bit 1 `skip` |
//! | 14    | `r` |
//! | 15    | `r_out` |
//! | 16    | `bp` |
//! | 17    | SM5A `mx`; SM510 `w` |
//! | 18    | SM5A `cb`; SM510 `bc`, bit 0 |
//! | 19    | SM5A `rsub`, bit 0 |
//! | 20-21 | `stack[0]` |
//! | 22-23 | `stack[1]` |
//! | 24-25 | `div` |
//! | 26    | `gamma` |
//! | 27    | `k` |
//! | 28    | bit 0 `ba`, bit 1 `b`, bit 2 `ext_wakeup`, bit 3 `halt` |
//! | 29-31 | zero, reserved |
//!
//! Nothing here affects the picture: the latch is saved beside the registers by each core, in the
//! part's own units. A load masks every field to the width the part has, so a blob that another
//! tool wrote cannot index a table out of its bounds.

/// Bytes the register block takes, the same for both parts.
pub(crate) const REGISTER_BYTES: usize = 32;

/// Packs one nibble a byte into two a byte, low nibble first, so `nibbles.len()` cells need
/// `nibbles.len().div_ceil(2)` bytes.
pub(crate) fn pack(nibbles: &[u8], out: &mut [u8]) {
    out.fill(0);
    for (at, &cell) in nibbles.iter().enumerate() {
        out[at / 2] |= (cell & 0xf) << (4 * (at % 2));
    }
}

/// Reads `nibbles.len()` cells back out of [`pack`]'s bytes, which must hold at least
/// `nibbles.len().div_ceil(2)` of them. A cell's nibble is masked, so a byte outside 0-15 reads as
/// its low four bits.
pub(crate) fn unpack(bytes: &[u8], nibbles: &mut [u8]) {
    for (at, cell) in nibbles.iter_mut().enumerate() {
        *cell = bytes[at / 2] >> (4 * (at % 2)) & 0xf;
    }
}

/// The number of bytes `cells` nibbles pack into.
pub(crate) const fn packed(cells: usize) -> usize {
    cells.div_ceil(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nibbles_round_trip_and_mask() {
        let cells = [0u8, 1, 2, 3, 0xf, 0xe, 0xd, 0xc, 0xb];
        let mut bytes = [0u8; 5];
        pack(&cells, &mut bytes);
        assert_eq!(bytes[0], 0x10, "cell 0 is the low nibble");
        assert_eq!(bytes[1], 0x32);
        assert_eq!(bytes[4], 0x0b, "an odd cell leaves the high nibble zero");
        let mut back = [0u8; 9];
        unpack(&bytes, &mut back);
        assert_eq!(back, cells);

        // A byte with junk in the high nibble reads as its low four bits, not a cell of sixteen.
        let junk = [0x1fu8, 0xff, 0xab, 0x70, 0x0f];
        unpack(&junk, &mut back);
        assert_eq!(back, [0xf, 0x1, 0xf, 0xf, 0xb, 0xa, 0x0, 0x7, 0xf]);
        assert_eq!(packed(9), 5);
        assert_eq!(packed(128), 64);
    }
}
