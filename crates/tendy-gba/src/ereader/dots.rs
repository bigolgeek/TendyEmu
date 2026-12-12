// Copyright (c) 2013-2020 Jeffrey Pfau
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
// Ported from mGBA (MPL-2.0), commit 6a2c66e6afc999c069edd1a4dd2f22f29ff39d7b; upstream path src/gba/cart/.
// SPDX-License-Identifier: MPL-2.0
//! The card's dot code: the black dots the sensor reads, and the `.raw`/`.bin` dumps that stand in
//! for a printed card (`docs/specs/m24/01-addons.md` §3.2-§3.4, slice C2 of #203).
//!
//! A printed e-Reader card is paper with black dots on it at 342 DPI, grouped into blocks about a
//! tenth of an inch wide. GBATEK, *e-Reader Dotcode Format*, gives the picture: 40 dot rows, a block
//! 35 columns wide, a cross of sync marks at each of its corners, an address bar between blocks, and
//! 1,040 data dots inside a block. The dots are not the bytes: each nibble takes five dots, chosen
//! so that no three black dots ever touch, so a byte is ten dots and a block is 104 bytes.
//! [`Grid`] is that picture — one byte a dot, 1,420 columns by 40 rows, the same size the sensor's
//! own dot buffer has.
//!
//! **Ported from mGBA** (`src/gba/cart/ereader.c`, MPL-2.0) is the writer: [`Grid::from_blocks`] and
//! the helpers under it are its e-Reader scan, with its sync and alignment marks, address codes, its
//! Reed-Solomon error info and the 4-to-5-bit expansion, and its tables verbatim. **Ours** is
//! [`Grid::read_block`], the inverse of that writer — the parser the round-trip test in
//! `tests/gba_ereader_dots.rs` is accepted on, since the slice wants a card to come back out of its
//! dots byte for byte. Not ported: the serial registers and the camera read, which are the sensor
//! ([`super`]) and the photo importer's business.
//!
//! **The dumps.** GBATEK, *e-Reader File Formats*, fixes what each container holds. A `.raw` file is
//! whole 104-byte blocks — address bars, sync marks and the 4-to-5-bit expansion excluded — so a
//! short strip is 18 of them (1,872 bytes) and a long strip 28 (2,912 bytes). A `.bin` file is the
//! strip's data region before it was cut into blocks: `I` fragments of 48 data bytes, `I` being 28
//! for a short strip and 44 for a long one, so 1,344 and 2,112 bytes. A `.bin` is not interleaved
//! and carries no block headers and no error info; [`cards`] puts those in, which is what the ported
//! writer needs to build dots.
//!
//! **Sizes.** A dump may hold more than one strip. When a length is a multiple of two of the four
//! strip sizes at once — 26,208 bytes is fourteen short `.raw` strips or nine long ones, and nothing
//! in the file says which — [`cards`] refuses it rather than guess.

/// Dots across one row of the grid: 28 long blocks of 35 columns, after the lead-in.
pub const GRID_STRIDE: usize = 1420;
/// Dot rows in the grid: the two sync rows, the data and the addressing.
pub const GRID_ROWS: usize = 40;

/// Bytes in one block of dot code: two of block header and 102 of data and error info.
pub const BLOCK_BYTES: usize = 104;
/// Dots in a block's data region: 104 bytes at ten dots each.
const BLOCK_DOTS: usize = 1_040;
/// Dots between one block's left edge and the next block's.
pub const BLOCK_WIDTH: usize = 35;
/// The dot column the first block starts at (GBATEK's address bar is the 200 dots before it).
pub const LEAD_IN: usize = 200;
/// Blocks in a short strip.
const SHORT_BLOCKS: usize = 18;
/// Blocks in a long strip.
const LONG_BLOCKS: usize = 28;
/// 48-byte fragments in a short strip's data region: 0x1C, its interleave value.
const SHORT_FRAGMENTS: usize = 0x1C;
/// Fragments in a long strip's data region: 0x2C, its interleave value.
const LONG_FRAGMENTS: usize = 0x2C;
/// Bytes of data in one fragment.
const FRAGMENT_BYTES: usize = 0x30;
/// Bytes of Reed-Solomon error info that follow a fragment's data.
const PARITY_BYTES: usize = 0x10;
/// Bytes of a block that hold data rather than the block header.
const BLOCK_DATA: usize = BLOCK_BYTES - 2;
/// Bytes a `.raw` file holding one short strip takes.
pub const RAW_SHORT: usize = SHORT_BLOCKS * BLOCK_BYTES;
/// Bytes a `.raw` file holding one long strip takes.
pub const RAW_LONG: usize = LONG_BLOCKS * BLOCK_BYTES;
/// Bytes a `.bin` file holding one short strip takes.
pub const BIN_SHORT: usize = SHORT_FRAGMENTS * FRAGMENT_BYTES;
/// Bytes a `.bin` file holding one long strip takes.
pub const BIN_LONG: usize = LONG_FRAGMENTS * FRAGMENT_BYTES;

/// The sync mark at a block's corner: a 5x5 cross (GBATEK, *Dotcode Format*, the `X` marks).
const ANCHOR: [(usize, usize); 21] = [
    (0, 1),
    (0, 2),
    (0, 3),
    (1, 0),
    (1, 1),
    (1, 2),
    (1, 3),
    (1, 4),
    (2, 0),
    (2, 1),
    (2, 2),
    (2, 3),
    (2, 4),
    (3, 0),
    (3, 1),
    (3, 2),
    (3, 3),
    (3, 4),
    (4, 1),
    (4, 2),
    (4, 3),
];
/// The two rows above and below the data that carry alignment dots.
const ALIGNMENT_ROWS: [usize; 2] = [2, 37];
/// Where the alignment dots sit across a block.
const ALIGNMENT_COLUMNS: [usize; 12] = [8, 10, 12, 14, 16, 18, 21, 23, 25, 27, 29, 31];
/// The three bands of data dots in a block: first row, rows, first column, dots per row.
const DATA_LAYOUT: [(usize, usize, usize, usize); 3] =
    [(4, 3, 7, 26), (7, 26, 3, 34), (33, 3, 7, 26)];

/// GBATEK's *4-Bit to 5-Bit Conversion* table: a nibble in five dots, so no three black dots
/// touch. High nibble first, then the low one: ten dots to a byte.
const NYBBLE_5BIT: [[u8; 5]; 16] = [
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 1],
    [0, 0, 0, 1, 0],
    [1, 0, 0, 1, 0],
    [0, 0, 1, 0, 0],
    [0, 0, 1, 0, 1],
    [0, 0, 1, 1, 0],
    [1, 0, 1, 1, 0],
    [0, 1, 0, 0, 0],
    [0, 1, 0, 0, 1],
    [0, 1, 0, 1, 0],
    [1, 0, 1, 0, 0],
    [0, 1, 1, 0, 0],
    [0, 1, 1, 0, 1],
    [1, 0, 0, 0, 1],
    [1, 0, 0, 0, 0],
];

/// The 16-bit address each block carries in its address bar, `ADDRESS_CODES[0..54]` from
/// GBATEK's *Address Columns* recurrence. Short strips start at 1, long ones at 25.
const ADDRESS_CODES: [u16; 54] = [
    1023, 1174, 2628, 3373, 4233, 6112, 6450, 7771, 8826, 9491, 11201, 11432, 12556, 13925, 14519,
    16350, 16629, 18332, 18766, 20007, 21379, 21738, 23096, 23889, 24944, 26137, 26827, 28578,
    29190, 30063, 31677, 31956, 33410, 34283, 35641, 35920, 37364, 38557, 38991, 40742, 41735,
    42094, 43708, 44501, 45169, 46872, 47562, 48803, 49544, 50913, 51251, 53082, 54014, 54679,
];

/// The standard 24-byte block header, `BLOCK_HEADER[0]` for a short strip and `[1]` for a long
/// one: dotcode type, first address, fragment size 0x40, error-info size 0x10, the interleave
/// value (0x1C or 0x2C) and its own 16 bytes of error info (GBATEK, *Block Header*).
const BLOCK_HEADER: [[u8; 0x18]; 2] = [
    [
        0x00, 0x02, 0x00, 0x01, 0x40, 0x10, 0x00, 0x1c, 0x10, 0x6f, 0x40, 0xda, 0x39, 0x25, 0x8e,
        0xe0, 0x7b, 0xb5, 0x98, 0xb6, 0x5b, 0xcf, 0x7f, 0x72,
    ],
    [
        0x00, 0x03, 0x00, 0x19, 0x40, 0x10, 0x00, 0x2c, 0x0e, 0x88, 0xed, 0x82, 0x50, 0x67, 0xfb,
        0xd1, 0x43, 0xee, 0x03, 0xc6, 0xc6, 0x2b, 0x2c, 0x93,
    ],
];

/// GF(256) powers, `pow[i] = alpha^i` over GBATEK's polynomial 0x187.
const RS_POW: [u8; 256] = [
    0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x87, 0x89, 0x95, 0xad, 0xdd, 0x3d, 0x7a, 0xf4,
    0x6f, 0xde, 0x3b, 0x76, 0xec, 0x5f, 0xbe, 0xfb, 0x71, 0xe2, 0x43, 0x86, 0x8b, 0x91, 0xa5, 0xcd,
    0x1d, 0x3a, 0x74, 0xe8, 0x57, 0xae, 0xdb, 0x31, 0x62, 0xc4, 0x0f, 0x1e, 0x3c, 0x78, 0xf0, 0x67,
    0xce, 0x1b, 0x36, 0x6c, 0xd8, 0x37, 0x6e, 0xdc, 0x3f, 0x7e, 0xfc, 0x7f, 0xfe, 0x7b, 0xf6, 0x6b,
    0xd6, 0x2b, 0x56, 0xac, 0xdf, 0x39, 0x72, 0xe4, 0x4f, 0x9e, 0xbb, 0xf1, 0x65, 0xca, 0x13, 0x26,
    0x4c, 0x98, 0xb7, 0xe9, 0x55, 0xaa, 0xd3, 0x21, 0x42, 0x84, 0x8f, 0x99, 0xb5, 0xed, 0x5d, 0xba,
    0xf3, 0x61, 0xc2, 0x03, 0x06, 0x0c, 0x18, 0x30, 0x60, 0xc0, 0x07, 0x0e, 0x1c, 0x38, 0x70, 0xe0,
    0x47, 0x8e, 0x9b, 0xb1, 0xe5, 0x4d, 0x9a, 0xb3, 0xe1, 0x45, 0x8a, 0x93, 0xa1, 0xc5, 0x0d, 0x1a,
    0x34, 0x68, 0xd0, 0x27, 0x4e, 0x9c, 0xbf, 0xf9, 0x75, 0xea, 0x53, 0xa6, 0xcb, 0x11, 0x22, 0x44,
    0x88, 0x97, 0xa9, 0xd5, 0x2d, 0x5a, 0xb4, 0xef, 0x59, 0xb2, 0xe3, 0x41, 0x82, 0x83, 0x81, 0x85,
    0x8d, 0x9d, 0xbd, 0xfd, 0x7d, 0xfa, 0x73, 0xe6, 0x4b, 0x96, 0xab, 0xd1, 0x25, 0x4a, 0x94, 0xaf,
    0xd9, 0x35, 0x6a, 0xd4, 0x2f, 0x5e, 0xbc, 0xff, 0x79, 0xf2, 0x63, 0xc6, 0x0b, 0x16, 0x2c, 0x58,
    0xb0, 0xe7, 0x49, 0x92, 0xa3, 0xc1, 0x05, 0x0a, 0x14, 0x28, 0x50, 0xa0, 0xc7, 0x09, 0x12, 0x24,
    0x48, 0x90, 0xa7, 0xc9, 0x15, 0x2a, 0x54, 0xa8, 0xd7, 0x29, 0x52, 0xa4, 0xcf, 0x19, 0x32, 0x64,
    0xc8, 0x17, 0x2e, 0x5c, 0xb8, 0xf7, 0x69, 0xd2, 0x23, 0x46, 0x8c, 0x9f, 0xb9, 0xf5, 0x6d, 0xda,
    0x33, 0x66, 0xcc, 0x1f, 0x3e, 0x7c, 0xf8, 0x77, 0xee, 0x5b, 0xb6, 0xeb, 0x51, 0xa2, 0xc3, 0x00,
];

/// The inverse table: `rev[pow[i]] = i`, with `rev[0]` the escape 0xFF.
const RS_REV: [u8; 256] = [
    0xff, 0x00, 0x01, 0x63, 0x02, 0xc6, 0x64, 0x6a, 0x03, 0xcd, 0xc7, 0xbc, 0x65, 0x7e, 0x6b, 0x2a,
    0x04, 0x8d, 0xce, 0x4e, 0xc8, 0xd4, 0xbd, 0xe1, 0x66, 0xdd, 0x7f, 0x31, 0x6c, 0x20, 0x2b, 0xf3,
    0x05, 0x57, 0x8e, 0xe8, 0xcf, 0xac, 0x4f, 0x83, 0xc9, 0xd9, 0xd5, 0x41, 0xbe, 0x94, 0xe2, 0xb4,
    0x67, 0x27, 0xde, 0xf0, 0x80, 0xb1, 0x32, 0x35, 0x6d, 0x45, 0x21, 0x12, 0x2c, 0x0d, 0xf4, 0x38,
    0x06, 0x9b, 0x58, 0x1a, 0x8f, 0x79, 0xe9, 0x70, 0xd0, 0xc2, 0xad, 0xa8, 0x50, 0x75, 0x84, 0x48,
    0xca, 0xfc, 0xda, 0x8a, 0xd6, 0x54, 0x42, 0x24, 0xbf, 0x98, 0x95, 0xf9, 0xe3, 0x5e, 0xb5, 0x15,
    0x68, 0x61, 0x28, 0xba, 0xdf, 0x4c, 0xf1, 0x2f, 0x81, 0xe6, 0xb2, 0x3f, 0x33, 0xee, 0x36, 0x10,
    0x6e, 0x18, 0x46, 0xa6, 0x22, 0x88, 0x13, 0xf7, 0x2d, 0xb8, 0x0e, 0x3d, 0xf5, 0xa4, 0x39, 0x3b,
    0x07, 0x9e, 0x9c, 0x9d, 0x59, 0x9f, 0x1b, 0x08, 0x90, 0x09, 0x7a, 0x1c, 0xea, 0xa0, 0x71, 0x5a,
    0xd1, 0x1d, 0xc3, 0x7b, 0xae, 0x0a, 0xa9, 0x91, 0x51, 0x5b, 0x76, 0x72, 0x85, 0xa1, 0x49, 0xeb,
    0xcb, 0x7c, 0xfd, 0xc4, 0xdb, 0x1e, 0x8b, 0xd2, 0xd7, 0x92, 0x55, 0xaa, 0x43, 0x0b, 0x25, 0xaf,
    0xc0, 0x73, 0x99, 0x77, 0x96, 0x5c, 0xfa, 0x52, 0xe4, 0xec, 0x5f, 0x4a, 0xb6, 0xa2, 0x16, 0x86,
    0x69, 0xc5, 0x62, 0xfe, 0x29, 0x7d, 0xbb, 0xcc, 0xe0, 0xd3, 0x4d, 0x8c, 0xf2, 0x1f, 0x30, 0xdc,
    0x82, 0xab, 0xe7, 0x56, 0xb3, 0x93, 0x40, 0xd8, 0x34, 0xb0, 0xef, 0x26, 0x37, 0x0c, 0x11, 0x44,
    0x6f, 0x78, 0x19, 0x9a, 0x47, 0x74, 0xa7, 0xc1, 0x23, 0x53, 0x89, 0xfb, 0x14, 0x5d, 0xf8, 0x97,
    0x2e, 0x4b, 0xb9, 0x60, 0x0f, 0xed, 0x3e, 0xe5, 0xf6, 0x87, 0xa5, 0x17, 0x3a, 0xa3, 0x3c, 0xb7,
];

/// The 16 generator coefficients for GBATEK's b0 = 0x78, low power first.
const RS_GG: [u8; 16] = [
    0x00, 0x4b, 0xeb, 0xd5, 0xef, 0x4c, 0x71, 0x00, 0xf4, 0x00, 0x71, 0x4c, 0xef, 0xd5, 0xeb, 0x4b,
];

/// Which strip a dump holds: the short card of 18 blocks, or the long one of 28.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strip {
    /// 1,872 bytes of `.raw` or 1,344 of `.bin`.
    Short,
    /// 2,912 bytes of `.raw` or 2,112 of `.bin`.
    Long,
}

impl Strip {
    /// Blocks in the strip's dot code.
    pub fn blocks(self) -> usize {
        match self {
            Strip::Short => SHORT_BLOCKS,
            Strip::Long => LONG_BLOCKS,
        }
    }

    /// Fragments in the strip's data region: 48 data bytes and 16 of error info each.
    pub fn fragments(self) -> usize {
        match self {
            Strip::Short => SHORT_FRAGMENTS,
            Strip::Long => LONG_FRAGMENTS,
        }
    }

    /// Bytes of a `.raw` file holding one strip.
    pub fn raw_bytes(self) -> usize {
        self.blocks() * BLOCK_BYTES
    }

    /// Bytes of a `.bin` file holding one strip.
    pub fn bin_bytes(self) -> usize {
        self.fragments() * FRAGMENT_BYTES
    }

    /// The address the first block's bar carries: short strips start at 1, long ones at 25.
    fn first_address(self) -> usize {
        match self {
            Strip::Short => 1,
            Strip::Long => 25,
        }
    }

    /// The 24-byte block header every block of the strip shares.
    fn header(self) -> &'static [u8; 0x18] {
        match self {
            Strip::Short => &BLOCK_HEADER[0],
            Strip::Long => &BLOCK_HEADER[1],
        }
    }
}

/// Why a dump could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DumpError {
    /// The length is none of the four strip sizes, or a multiple of two of them at once.
    Size(usize),
}

/// One card's dot code: 40 rows of 1,420 dots, one byte a dot, the way the sensor's dot buffer is
/// laid out.
#[derive(Clone, Debug)]
pub struct Grid {
    /// The dots, row after row: nonzero is a black dot.
    dots: Box<[u8]>,
    /// The strip the dots were laid out for.
    strip: Strip,
    /// How many blocks the writer filled in.
    written: usize,
}

impl Grid {
    /// Lay `blocks` out as dot code, the way the ported writer does: sync marks and an address bar
    /// at every block boundary, alignment dots above and below each block, then the data dots.
    ///
    /// `blocks` need not be a whole strip — a parser test writes one block — but it cannot be more
    /// than a long strip holds.
    pub fn from_blocks(strip: Strip, blocks: &[[u8; BLOCK_BYTES]]) -> Grid {
        assert!(
            blocks.len() <= LONG_BLOCKS,
            "a card holds at most {LONG_BLOCKS} blocks, not {}",
            blocks.len()
        );
        let mut grid = Grid {
            dots: vec![0; GRID_STRIDE * GRID_ROWS].into_boxed_slice(),
            strip,
            written: blocks.len(),
        };
        // The address bar is drawn at the left edge of every block and once more after the last.
        for index in 0..=blocks.len() {
            let column = LEAD_IN + BLOCK_WIDTH * index;
            grid.write_anchor(column);
            grid.write_address(column, index);
        }
        for (index, block) in blocks.iter().enumerate() {
            let column = LEAD_IN + BLOCK_WIDTH * index;
            grid.write_alignment(column);
            grid.write_data(column, block);
        }
        grid
    }

    /// The strip these dots were laid out for.
    pub fn strip(&self) -> Strip {
        self.strip
    }

    /// A grid whose dots came from somewhere other than the writer — the 1,200 DPI importer's
    /// ([`super::photo`]): `dots` is [`GRID_ROWS`] rows of [`GRID_STRIDE`] bytes, one a dot, the
    /// layout [`Grid::dot`] reads. `None` when the buffer is not a whole grid's.
    ///
    /// The strip's own block count comes with the strip: a scan that holds none of a block's
    /// marks is a block [`Grid::read_block`] refuses, not a different strip.
    pub fn from_dots(strip: Strip, dots: &[u8]) -> Option<Grid> {
        (dots.len() == GRID_STRIDE * GRID_ROWS).then(|| Grid {
            dots: dots.into(),
            strip,
            written: strip.blocks(),
        })
    }

    /// How many blocks the writer filled in.
    pub fn blocks(&self) -> usize {
        self.written
    }

    /// Whether the dot at `row`, `column` is black. Panics off the grid.
    pub fn dot(&self, row: usize, column: usize) -> bool {
        self.dots[row * GRID_STRIDE + column] != 0
    }

    /// Read block `index` back out of the dots: the inverse of [`Grid::from_blocks`].
    ///
    /// `None` when there is no such block, when its sync marks, alignment dots or address bar are
    /// not where the writer put them — a crooked card is what the BIOS would refuse — or when a dot
    /// group is not one of the sixteen codes, which is a dot the sensor could not decode.
    pub fn read_block(&self, index: usize) -> Option<[u8; BLOCK_BYTES]> {
        if index >= self.written {
            return None;
        }
        let column = LEAD_IN + BLOCK_WIDTH * index;
        if !self.marks_are_present(index, column) {
            return None;
        }
        block_of_dots(&self.data_dots(column))
    }

    /// Whether the marks that frame block `index` are all where they belong.
    fn marks_are_present(&self, index: usize, column: usize) -> bool {
        let address = ADDRESS_CODES[self.strip.first_address() + index];
        let anchors = ANCHOR
            .iter()
            .all(|&(row, offset)| self.dot(row, column + offset))
            && ANCHOR
                .iter()
                .all(|&(row, offset)| self.dot(row, column + BLOCK_WIDTH + offset));
        let address_bar = self.dot(7, column + 2)
            && (0..16).all(|bit| {
                let dot = self.dot(16 + bit, column + 2);
                dot == (address >> (15 - bit) & 1 == 1)
            });
        let alignment = ALIGNMENT_ROWS.iter().all(|&row| {
            ALIGNMENT_COLUMNS
                .iter()
                .all(|&offset| self.dot(row, column + offset))
        });
        anchors && address_bar && alignment
    }

    /// The 1,040 data dots of block `index`, in the order the writer laid them down.
    fn data_dots(&self, column: usize) -> [u8; BLOCK_DOTS] {
        let mut dots = [0u8; BLOCK_DOTS];
        let mut at = 0;
        for (first_row, rows, first_column, wide) in DATA_LAYOUT {
            for row in first_row..first_row + rows {
                for offset in 0..wide {
                    dots[at] = u8::from(self.dot(row, column + first_column + offset));
                    at += 1;
                }
            }
        }
        dots
    }

    /// One sync mark: the cross at the left edge of `column`.
    fn write_anchor(&mut self, column: usize) {
        for (row, offset) in ANCHOR {
            self.set(row, column + offset);
        }
    }

    /// The alignment dots above and below the block at `column`.
    fn write_alignment(&mut self, column: usize) {
        for row in ALIGNMENT_ROWS {
            for offset in ALIGNMENT_COLUMNS {
                self.set(row, column + offset);
            }
        }
    }

    /// The address bar at `column`: a mark in row 7, then the 16-bit code in rows 16 to 31, most
    /// significant bit at the top (GBATEK, *Address Columns*).
    fn write_address(&mut self, column: usize, index: usize) {
        self.set(7, column + 2);
        let address = ADDRESS_CODES[self.strip.first_address() + index];
        for bit in 0..16 {
            if address >> (15 - bit) & 1 == 1 {
                self.set(16 + bit, column + 2);
            }
        }
    }

    /// The data dots of one block, ten dots to a byte.
    fn write_data(&mut self, column: usize, block: &[u8; BLOCK_BYTES]) {
        let dots = dots_of_block(block);
        let mut at = 0;
        for (first_row, rows, first_column, wide) in DATA_LAYOUT {
            for row in first_row..first_row + rows {
                for offset in 0..wide {
                    if dots[at] != 0 {
                        self.set(row, column + first_column + offset);
                    }
                    at += 1;
                }
            }
        }
    }

    /// Set one dot.
    fn set(&mut self, row: usize, column: usize) {
        self.dots[row * GRID_STRIDE + column] = 1;
    }
}

/// The dot storage for one card, or a refusal naming the dump's length. One [`Grid`] per strip, so
/// a dump holding several strips gives several cards.
pub fn cards(dump: &[u8]) -> Result<Vec<Grid>, DumpError> {
    let length = dump.len();
    let mut found = None;
    for &(strip, raw, size) in &CONTAINERS {
        if length != 0 && length.is_multiple_of(size) {
            if found.is_some() {
                return Err(DumpError::Size(length));
            }
            found = Some((strip, raw, length / size));
        }
    }
    let Some((strip, raw, count)) = found else {
        return Err(DumpError::Size(length));
    };
    let mut cards = Vec::with_capacity(count);
    for index in 0..count {
        let blocks = if raw {
            let strip_bytes = &dump[index * strip.raw_bytes()..][..strip.raw_bytes()];
            strip_bytes.as_chunks::<BLOCK_BYTES>().0.to_vec()
        } else {
            let strip_bytes = &dump[index * strip.bin_bytes()..][..strip.bin_bytes()];
            blocks_of_fragments(strip, strip_bytes)
        };
        cards.push(Grid::from_blocks(strip, &blocks));
    }
    Ok(cards)
}

/// The four container sizes a dump may have, and whether it is a `.raw` of whole blocks.
const CONTAINERS: [(Strip, bool, usize); 4] = [
    (Strip::Long, true, RAW_LONG),
    (Strip::Long, false, BIN_LONG),
    (Strip::Short, true, RAW_SHORT),
    (Strip::Short, false, BIN_SHORT),
];

/// Cut a `.bin` strip into the blocks the dot code wants.
///
/// The data region is interleaved: every fragment's first byte, then every fragment's second, and
/// so on, 64 bytes to a fragment (48 of data and 16 of error info), skipping the two block-header
/// bytes at each 104-byte boundary (GBATEK, *Interleaved Fragments*). The error info is the
/// Reed-Solomon code of the fragment's 48 bytes, and the block header is the strip's 24-byte one,
/// two bytes to a block and repeated after twelve.
fn blocks_of_fragments(strip: Strip, bin: &[u8]) -> Vec<[u8; BLOCK_BYTES]> {
    let fragments = strip.fragments();
    let mut parity = vec![[0u8; PARITY_BYTES]; fragments];
    for (index, fragment) in bin.as_chunks::<FRAGMENT_BYTES>().0.iter().enumerate() {
        parity[index] = error_info(fragment);
    }
    let mut blocks = vec![[0u8; BLOCK_BYTES]; strip.blocks()];
    let header = strip.header();
    for (index, block) in blocks.iter_mut().enumerate() {
        let at = (2 * index) % header.len();
        block[0] = header[at];
        block[1] = header[at + 1];
    }
    let mut at = 0;
    for offset in 0..FRAGMENT_BYTES + PARITY_BYTES {
        for fragment in 0..fragments {
            blocks[at / BLOCK_DATA][2 + at % BLOCK_DATA] = if offset < FRAGMENT_BYTES {
                bin[fragment * FRAGMENT_BYTES + offset]
            } else {
                parity[fragment][offset - FRAGMENT_BYTES]
            };
            at += 1;
        }
    }
    blocks
}

/// The 16 bytes of Reed-Solomon error info for a fragment's 48 data bytes.
///
/// GBATEK, *Error Correction*: the data goes in reversed, the 16-byte register is divided by the
/// generator polynomial, and the result is inverted and handed back reversed.
fn error_info(data: &[u8; FRAGMENT_BYTES]) -> [u8; PARITY_BYTES] {
    let mut register = [0u8; PARITY_BYTES * 4];
    for (index, &byte) in data.iter().enumerate() {
        register[register.len() - 1 - index] = byte;
    }
    for index in 0..FRAGMENT_BYTES {
        let step =
            RS_REV[usize::from(register[register.len() - 1 - index] ^ register[PARITY_BYTES - 1])];
        for power in (0..PARITY_BYTES).rev() {
            let mut byte = if power == 0 { 0 } else { register[power - 1] };
            if step != 0xFF {
                let generator = RS_GG[power];
                if generator != 0xFF {
                    let sum = u16::from(generator) + u16::from(step);
                    let sum = if sum >= 0xFF { sum - 0xFF } else { sum };
                    byte ^= RS_POW[usize::from(sum)];
                }
            }
            register[power] = byte;
        }
    }
    let mut parity = [0u8; PARITY_BYTES];
    for (index, byte) in parity.iter_mut().enumerate() {
        *byte = !register[PARITY_BYTES - 1 - index];
    }
    parity
}

/// A block's 104 bytes as its 1,040 dots, five to a nibble.
fn dots_of_block(block: &[u8; BLOCK_BYTES]) -> [u8; BLOCK_DOTS] {
    let mut dots = [0u8; BLOCK_DOTS];
    for (index, &byte) in block.iter().enumerate() {
        for (half, nibble) in [byte >> 4, byte & 0xF].iter().enumerate() {
            let code = NYBBLE_5BIT[usize::from(*nibble)];
            dots[index * 10 + half * 5..][..5].copy_from_slice(&code);
        }
    }
    dots
}

/// 1,040 dots back into a block's 104 bytes, or `None` when a group of five is no code.
fn block_of_dots(dots: &[u8; BLOCK_DOTS]) -> Option<[u8; BLOCK_BYTES]> {
    let mut block = [0u8; BLOCK_BYTES];
    for (index, byte) in block.iter_mut().enumerate() {
        let high = nibble_of(&dots[index * 10..index * 10 + 5])?;
        let low = nibble_of(&dots[index * 10 + 5..index * 10 + 10])?;
        *byte = (high << 4) | low;
    }
    Some(block)
}

/// Which nibble a five-dot code stands for.
fn nibble_of(dots: &[u8]) -> Option<u8> {
    let at = NYBBLE_5BIT
        .iter()
        .position(|code| code.as_slice() == dots)?;
    Some(at as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GBATEK's *create_pow_and_rev_tables*: `pow[i]` is `alpha^i` over polynomial 0x187 and `rev`
    /// is its inverse, `rev[0]` the escape 0xFF.
    #[test]
    fn the_field_tables_are_gbateks() {
        let mut pow = [0u8; 256];
        let mut rev = [0u8; 256];
        pow[0xFF] = 0;
        rev[0] = 0xFF;
        let mut x = 1u16;
        for (i, slot) in pow.iter_mut().enumerate().take(0xFF) {
            *slot = x as u8;
            rev[usize::from(x as u8)] = i as u8;
            x *= 2;
            if x >= 0x100 {
                x ^= 0x187;
            }
        }
        assert_eq!(RS_POW, pow, "the power table");
        assert_eq!(RS_REV, rev, "the inverse table");
    }

    /// GBATEK's *create_gg_table* for b0 = 0x78 and 16 bytes of error info.
    #[test]
    fn the_generator_polynomial_is_gbateks() {
        let mut gg = [0u8; 16];
        gg[0] = RS_POW[0x78];
        for i in 1..16 {
            gg[i] = 1;
            for j in (0..=i).rev() {
                let mut y = if j == 0 { 0 } else { gg[j - 1] };
                let x = gg[j];
                if x != 0 {
                    let mut power = u16::from(RS_REV[usize::from(x)]) + 0x78 + i as u16;
                    if power >= 0xFF {
                        power -= 0xFF;
                    }
                    y ^= RS_POW[usize::from(power)];
                }
                gg[j] = y;
            }
        }
        for byte in &mut gg {
            *byte = RS_REV[usize::from(*byte)];
        }
        assert_eq!(RS_GG, gg);
    }

    /// GBATEK's *Address Columns*: `addr[0]` is 0x03FF and each next one is the last xor
    /// `(i & -i) * 0x769`, with the low bits folded back in every 8, 16 and 32 steps.
    #[test]
    fn the_address_codes_are_gbateks() {
        let mut address = 0x03FFu16;
        assert_eq!(address, ADDRESS_CODES[0]);
        for i in 1..=53u16 {
            address ^= (i & 0u16.wrapping_sub(i)).wrapping_mul(0x769);
            if i & 0x07 == 0 {
                address ^= 0x769;
            }
            if i & 0x0F == 0 {
                address ^= 0x769 * 2;
            }
            if i & 0x1F == 0 {
                address ^= (0x769 * 4) ^ 0x769;
            }
            assert_eq!(address, ADDRESS_CODES[usize::from(i)], "address {i}");
        }
    }

    /// GBATEK's *verify_error_info*: the 16 syndromes of a fragment with good error info are all
    /// zero, so the encoder's bytes are the code the decoder expects.
    #[test]
    fn the_error_info_verifies_against_gbateks_syndromes() {
        let mut data = [0u8; FRAGMENT_BYTES];
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = 0x80 | index as u8;
        }
        let mut fragment = [0u8; FRAGMENT_BYTES + PARITY_BYTES];
        fragment[..FRAGMENT_BYTES].copy_from_slice(&data);
        fragment[FRAGMENT_BYTES..].copy_from_slice(&error_info(&data));

        let mut check = fragment;
        check.reverse();
        for byte in &mut check[..PARITY_BYTES] {
            *byte = !*byte;
        }
        for byte in &mut check {
            *byte = RS_REV[usize::from(*byte)];
        }
        for root in 0x78..0x78 + 16 {
            let mut syndrome = 0u8;
            let mut step = 0u16;
            for &byte in &check {
                let value = u16::from(byte);
                if value != 0xFF {
                    let sum = value + step;
                    let sum = if sum >= 0xFF { sum - 0xFF } else { sum };
                    syndrome ^= RS_POW[usize::from(sum)];
                }
                step += root;
                if step >= 0xFF {
                    step -= 0xFF;
                }
            }
            assert_eq!(syndrome, 0, "syndrome at 0x{root:02x}");
        }
    }
}
