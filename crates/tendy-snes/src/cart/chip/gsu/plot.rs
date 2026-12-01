//! The bitmap plotter: `COLOR`, `GETC`, `CMODE`, `PLOT` and `RPIX` (fullsnes "SNES Cart GSU-n
//! Bitmap I/O Ports" and "SNES Cart GSU-n Pixel-Cache").
//!
//! `PLOT` draws `COLR` at `(R1, R2)` into Game Pak RAM and then advances `R1`. Transparency and
//! dithering read `POR`. Pixel *X* lives at bit `7 - (X AND 7)` of its plane byte, plane 0 in the
//! byte at the row address and plane 1 in the next one (spec 2.9 marks both choices UNVERIFIED;
//! the `PLOT` and `RPIX` tests pin them).
//!
//! The primary cache holds one eight-pixel row. A plot to another row, or the eighth distinct
//! pixel of the row, forwards it: each flagged pixel is merged into the plane bytes already in
//! RAM. Level 0 merges immediately (there is no reason to delay a write it will have to make), so
//! the secondary cache is always empty; `RPIX` flushes first so it reads what was just plotted.

use super::Gsu;
use crate::cart::chip::CartMem;

use super::PixelCache;

/// `POR` bits.
const POR_TRANSPARENT: u8 = 0x01;
const POR_DITHER: u8 = 0x02;
const POR_HIGH: u8 = 0x04;
const POR_FREEZE: u8 = 0x08;
const POR_OBJ: u8 = 0x10;

impl Gsu {
    /// `COLOR`/`GETC`: replay `POR`'s high-nibble and freeze rules onto `COLR`.
    pub(super) fn write_color(&mut self, value: u8) {
        let mut value = value;
        if self.por & POR_HIGH != 0 {
            // The low nibble is replaced by the high one.
            value = (value & 0xF0) | (value >> 4);
        }
        if self.por & POR_FREEZE != 0 {
            self.colr = (self.colr & 0xF0) | (value & 0x0F);
        } else {
            self.colr = value;
        }
    }

    /// Bits per pixel: 2, 4 or 8 (`SCMR` bits 0-1).
    fn depth(&self) -> u32 {
        match self.scmr & 0x03 {
            0 => 2,
            1 => 4,
            _ => 8,
        }
    }

    /// The bits a pixel value occupies.
    fn pixel_mask(&self) -> u8 {
        match self.depth() {
            2 => 0x03,
            4 => 0x0F,
            _ => 0xFF,
        }
    }

    /// The bits the "is this colour 0" test looks at: with freeze-high set it only looks at the
    /// low nibble even in 256-colour mode (fullsnes "Disable/Enable the color 0").
    fn zero_mask(&self) -> u8 {
        if self.por & POR_FREEZE != 0 {
            match self.depth() {
                2 => 0x03,
                4 => 0x0F,
                _ => 0x0F,
            }
        } else {
            self.pixel_mask()
        }
    }

    /// `BitMapTileNumber(X,Y)` from fullsnes, whose `HT` is `SCMR` bit 2 (HT0) and bit 5 (HT1) —
    /// except that `POR` bit 4 forces OBJ mode and the height bits are then ignored.
    fn tile_number(&self, x: u16, y: u16) -> u32 {
        let x = u32::from(x & 0x00FF);
        let y = u32::from(y & 0x00FF);
        let height = if self.por & POR_OBJ != 0 {
            3
        } else {
            u32::from((self.scmr >> 2) & 0x01) | (u32::from((self.scmr >> 5) & 0x01) << 1)
        };
        match height {
            0 => (x / 8) * 0x10 + (y / 8),
            1 => (x / 8) * 0x14 + (y / 8),
            2 => (x / 8) * 0x18 + (y / 8),
            _ => {
                (y / 0x80) * 0x200 + (x / 0x80) * 0x100 + ((y / 8) & 0x0F) * 0x10 + ((x / 8) & 0x0F)
            }
        }
    }

    /// `BitMapRowAddress` from fullsnes: the tile's first plane pair, plus the row's two bytes.
    fn row_address(&self, x: u16, y: u16) -> u32 {
        let tile = self.tile_number(x, y);
        let stride = match self.depth() {
            2 => 0x10,
            4 => 0x20,
            _ => 0x40,
        };
        tile * stride + (u32::from(self.scbr) << 10) + (u32::from(y & 7) * 2)
    }

    /// The plane byte holding bit `plane` of a pixel, and that bit's position in it.
    fn plane(&self, row: u32, x: u16, plane: u32) -> (u32, u32) {
        (
            row + (plane >> 1) * 0x10 + (plane & 1),
            7 - u32::from(x & 7),
        )
    }

    /// The colour of the pixel at `(x, y)` as it stands in RAM.
    pub(super) fn read_pixel(&self, ram: &[u8], x: u16, y: u16) -> u8 {
        let row = self.row_address(x, y);
        let mut value = 0u8;
        for plane in 0..self.depth() {
            let (address, bit) = self.plane(row, x, plane);
            let byte = self.ram_at(ram, address);
            value |= ((byte >> bit) & 1) << plane;
        }
        value
    }

    /// Writes one pixel into the plane bytes, leaving every other bit alone.
    fn write_pixel(&mut self, mem: &mut CartMem, x: u16, y: u16, value: u8) {
        let row = self.row_address(x, y);
        for plane in 0..self.depth() {
            let (address, bit) = self.plane(row, x, plane);
            let mut byte = self.ram_at(mem.ram, address);
            if (value >> plane) & 1 != 0 {
                byte |= 1 << bit;
            } else {
                byte &= !(1 << bit);
            }
            self.store_ram_byte(mem, address, byte);
        }
    }

    /// `PLOT`: draw `COLR` at `(R1, R2)`, then `R1 = R1 + 1` whatever happened.
    pub(super) fn plot(&mut self, mem: &mut CartMem) {
        let x = self.r[1];
        let y = self.r[2];
        self.r[1] = x.wrapping_add(1);
        let px = (x & 0x00FF) as u8;
        let py = (y & 0x00FF) as u8;

        let mut colour = self.colr & self.pixel_mask();
        if self.por & POR_DITHER != 0 && self.depth() != 8 && (x ^ y) & 1 != 0 {
            colour = (self.colr >> 4) & self.pixel_mask();
        }
        if colour & self.zero_mask() == 0 && self.por & POR_TRANSPARENT == 0 {
            return;
        }

        if self.pix[0].valid && (self.pix[0].x_row != px & 0xF8 || self.pix[0].y != py) {
            self.flush_primary(mem);
        }
        if !self.pix[0].valid {
            self.pix[0] = PixelCache {
                x_row: px & 0xF8,
                y: py,
                pixels: [0; 8],
                flags: 0,
                valid: true,
            };
        }
        let index = usize::from(px & 7);
        self.pix[0].pixels[index] = colour;
        self.pix[0].flags |= 1 << index;
        if self.pix[0].flags == 0xFF {
            self.flush_primary(mem);
        }
    }

    /// `RPIX`: flush both caches, then read the pixel at `(R1, R2)` without moving it.
    pub(super) fn rpix(&mut self, mem: &mut CartMem) {
        self.plot_flush(mem);
        let value = self.read_pixel(mem.ram, self.r[1], self.r[2]);
        self.set_sz(u16::from(value));
        self.set_flag(0x0010, false);
        self.write_dreg(u16::from(value));
    }

    /// Forwards every cache to Game Pak RAM.
    pub(super) fn plot_flush(&mut self, mem: &mut CartMem) {
        self.flush_primary(mem);
        self.pix[1].valid = false;
        self.pix[1].flags = 0;
    }

    /// Merges the primary cache's flagged pixels into RAM and empties it.
    fn flush_primary(&mut self, mem: &mut CartMem) {
        if !self.pix[0].valid {
            return;
        }
        for index in 0..8u8 {
            if self.pix[0].flags & (1 << index) == 0 {
                continue;
            }
            let x = u16::from(self.pix[0].x_row) + u16::from(index);
            let y = u16::from(self.pix[0].y);
            let value = self.pix[0].pixels[usize::from(index)];
            self.write_pixel(mem, x, y, value);
        }
        self.pix[0].valid = false;
        self.pix[0].flags = 0;
    }
}
