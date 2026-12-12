// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/MinxLCD.c.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2014  JustBurn

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

//! The LCD controller: a 96x64 panel behind a command interface.
//!
//! The panel is not memory mapped. A game talks to it through two bytes, `$20FE` for a command
//! and `$20FF` for a byte of display memory: set the page (`0xB0`-`0xB8`), set the column
//! (`0x00`-`0x1F`), write or read a byte, advance. The controller holds 132 columns by nine pages
//! of eight rows, of which the panel shows the first 96 columns and eight pages.
//!
//! The PRC normally fills that memory itself (`Prc` copies its 768-byte frame in), and the screen
//! is only recomputed when the 72 Hz refresh arrives and something changed. A game can also write
//! the display memory by hand and leave the PRC off; both paths end in [`Lcd::refresh`].
//!
//! The contrast register and the on/off, invert-all and set-all-pixels commands are kept because
//! games read the status byte and some flash the whole screen. The analog colour and brightness
//! levels are not: this panel is monochrome, and the port exposes one bit per pixel.

/// The panel's width in pixels.
pub const WIDTH: usize = 96;
/// The panel's height in pixels.
pub const HEIGHT: usize = 64;
/// The panel in pixels, one byte each, as the renderer sees it.
pub const PIXELS: usize = WIDTH * HEIGHT;
/// The packed form: 96 columns by 64 rows, one bit per pixel, eight rows to a byte.
pub const BITMAP_LEN: usize = PIXELS / 8;
/// What [`Lcd::state`] carries: display memory, the panel and sixteen bytes of position and flags.
pub const STATE_LEN: usize = DATA_LEN + PIXELS + 16;

/// The controller's display memory: 256 columns of nine pages, of which 132 by nine are addressed.
const DATA_LEN: usize = 256 * 9;
/// The last addressable column.
const LAST_COLUMN: u8 = 131;

/// The LCD controller registers, and the display memory behind them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lcd {
    /// Display memory, 256 bytes a page, bit `row & 7` of each byte.
    data: [u8; DATA_LEN],
    /// The panel as the renderer left it, one byte per pixel.
    pixels: [u8; PIXELS],
    /// `$FE` reads this back: `0x40` with bit 5 set while the display is on.
    column: u8,
    page: u8,
    start_line: u8,
    /// The last value written to the contrast register; the analog level is not modelled.
    contrast: u8,
    /// The next command or data byte is a contrast value.
    set_contrast: bool,
    /// The contrast register's ceiling is in force.
    max_contrast: bool,
    segment_dir: bool,
    set_all: bool,
    invert_all: bool,
    display_on: bool,
    row_order: bool,
    read_modify: bool,
    /// The column a read-modify-write run started at.
    rmw_column: u8,
    /// The part returns the byte it read last until a dummy read has been made.
    require_dummy: bool,
    /// The last byte a data read returned, which a dummy read hands back again.
    read_data: u8,
    /// Something changed since the last refresh.
    dirty: bool,
}

impl Lcd {
    /// A controller out of reset: display memory and panel clear, contrast at its middle setting.
    pub fn new() -> Lcd {
        let mut lcd = Lcd {
            data: [0; DATA_LEN],
            pixels: [0; PIXELS],
            column: 0,
            page: 0,
            start_line: 0,
            contrast: 0,
            set_contrast: false,
            max_contrast: false,
            segment_dir: false,
            set_all: false,
            invert_all: false,
            display_on: false,
            row_order: false,
            read_modify: false,
            rmw_column: 0,
            require_dummy: false,
            read_data: 0x40,
            dirty: false,
        };
        lcd.reset();
        lcd
    }

    /// The reset a power-on, or the reset command, leaves: all registers clear, contrast at `$1F`.
    pub fn reset(&mut self) {
        self.data = [0; DATA_LEN];
        self.pixels = [0; PIXELS];
        self.column = 0;
        self.page = 0;
        self.start_line = 0;
        self.set_contrast = false;
        self.max_contrast = false;
        self.segment_dir = false;
        self.set_all = false;
        self.invert_all = false;
        self.display_on = false;
        self.row_order = false;
        self.read_modify = false;
        self.rmw_column = 0;
        self.require_dummy = false;
        self.set_contrast_level(0x1F);
    }

    /// The register block, `$FE` and `$FF`.
    pub const fn handles(reg: u8) -> bool {
        reg == 0xFE || reg == 0xFF
    }

    /// Reads a register, or a byte of display memory. A data read is a read: it advances the
    /// column, so this takes the controller mutably.
    pub fn read_reg(&mut self, reg: u8) -> u8 {
        if reg == 0xFE {
            if self.set_contrast {
                self.set_contrast = false;
                // A contrast query: upstream answers zero and pushes the contrast to its ceiling.
                self.set_contrast_level(0x3F);
                0
            } else {
                0x40 | if self.display_on { 0x20 } else { 0 }
            }
        } else if self.set_contrast {
            self.set_contrast = false;
            self.set_contrast_level(0x3F);
            self.read_data = 0;
            0
        } else if !self.require_dummy {
            let address = self.address();
            self.read_data = self.data[address];
            if self.page >= 8 {
                self.read_data &= 0x01;
            }
            if !self.read_modify {
                self.column = (self.column + 1).min(LAST_COLUMN);
                self.require_dummy = true;
            }
            self.read_data
        } else {
            self.require_dummy = false;
            self.read_data
        }
    }

    /// Writes a command, or a byte of display memory.
    pub fn write_reg(&mut self, reg: u8, value: u8) {
        if reg == 0xFF {
            self.write_data(value);
        } else if self.set_contrast {
            self.set_contrast = false;
            self.set_contrast_level(value & 0x3F);
        } else {
            self.write_command(value);
        }
    }

    /// Copies a composed 96x64 frame into display memory, as the PRC does once a frame.
    pub fn write_frame(&mut self, frame: &[u8; BITMAP_LEN]) {
        for page in 0..8usize {
            for column in 0..WIDTH {
                let address = (page << 8)
                    + if self.segment_dir {
                        (LAST_COLUMN as usize) - column
                    } else {
                        column
                    };
                self.data[address] = frame[page * WIDTH + column];
            }
        }
        self.page = 7;
        self.column = 96;
        self.require_dummy = true;
        self.read_modify = false;
        self.dirty = true;
    }

    /// Recomputes the panel from display memory, as the 72 Hz refresh does.
    ///
    /// Upstream only re-renders when something changed and never clears that flag, so the panel is
    /// recomputed on every refresh after the first write; that is what this does too.
    pub fn refresh(&mut self) {
        if !self.dirty {
            return;
        }
        if !self.display_on {
            self.pixels = [0; PIXELS];
            return;
        }
        for y in 0..HEIGHT {
            let mut source = (y + self.start_line as usize) & (HEIGHT - 1);
            if self.row_order {
                source = HEIGHT - 1 - source;
            }
            for x in 0..WIDTH {
                let pixel = (self.data[(source >> 3) * 256 + x] >> (source & 7)) & 1;
                self.pixels[y * WIDTH + x] = (pixel ^ self.invert_all as u8) | self.set_all as u8;
            }
        }
    }

    /// The whole controller for a save state: display memory, the rendered panel, and the sixteen
    /// bytes of position and flags (`04-pokemon-mini.md` §7 crops this to the 768-byte bitmap; a
    /// game may write display memory directly, so the memory and the panel it last produced ride
    /// along and a resume is exact).
    pub fn state(&self) -> [u8; STATE_LEN] {
        let mut out = [0u8; STATE_LEN];
        out[..DATA_LEN].copy_from_slice(&self.data);
        out[DATA_LEN..DATA_LEN + PIXELS].copy_from_slice(&self.pixels);
        let at = DATA_LEN + PIXELS;
        out[at] = self.column;
        out[at + 1] = self.page;
        out[at + 2] = self.start_line;
        out[at + 3] = self.contrast;
        out[at + 4] = u8::from(self.set_contrast)
            | u8::from(self.max_contrast) << 1
            | u8::from(self.segment_dir) << 2
            | u8::from(self.set_all) << 3
            | u8::from(self.invert_all) << 4
            | u8::from(self.display_on) << 5
            | u8::from(self.row_order) << 6
            | u8::from(self.read_modify) << 7;
        out[at + 5] = self.rmw_column;
        out[at + 6] = u8::from(self.require_dummy);
        out[at + 7] = self.read_data;
        out[at + 8] = u8::from(self.dirty);
        out
    }

    /// Restores what [`Lcd::state`] wrote, or `false` when a flag byte is not a flag.
    pub fn load_state(&mut self, state: &[u8]) -> bool {
        let Some(state) = state.get(..STATE_LEN) else {
            return false;
        };
        let at = DATA_LEN + PIXELS;
        if state[at + 6] > 1 || state[at + 8] > 1 {
            return false;
        }
        self.data.copy_from_slice(&state[..DATA_LEN]);
        self.pixels
            .copy_from_slice(&state[DATA_LEN..DATA_LEN + PIXELS]);
        let flags = state[at + 4];
        self.column = state[at];
        self.page = state[at + 1];
        self.start_line = state[at + 2];
        self.contrast = state[at + 3] & 0x3F;
        self.set_contrast = flags & 0x01 != 0;
        self.max_contrast = flags & 0x02 != 0;
        self.segment_dir = flags & 0x04 != 0;
        self.set_all = flags & 0x08 != 0;
        self.invert_all = flags & 0x10 != 0;
        self.display_on = flags & 0x20 != 0;
        self.row_order = flags & 0x40 != 0;
        self.read_modify = flags & 0x80 != 0;
        self.rmw_column = state[at + 5];
        self.require_dummy = state[at + 6] != 0;
        self.read_data = state[at + 7];
        self.dirty = state[at + 8] != 0;
        true
    }

    /// The panel as rendered: one byte per pixel, 0 or 1.
    pub fn pixels(&self) -> &[u8; PIXELS] {
        &self.pixels
    }

    /// The packed form of the panel: 96 columns, eight rows a byte, bit `y & 7` of byte
    /// `(y >> 3) * 96 + x`. This is the 768-byte bitmap a save state or a frame pin hashes.
    pub fn bitmap(&self) -> [u8; BITMAP_LEN] {
        let mut bitmap = [0; BITMAP_LEN];
        for (pixel, (y, x)) in self
            .pixels
            .iter()
            .zip((0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (y, x))))
        {
            if *pixel != 0 {
                bitmap[(y >> 3) * WIDTH + x] |= 1 << (y & 7);
            }
        }
        bitmap
    }

    /// The display memory, for tests and save states.
    pub fn data(&self) -> &[u8; DATA_LEN] {
        &self.data
    }

    /// Where a data byte goes, or comes from, given the page and the segment direction.
    fn address(&self) -> usize {
        let column = if self.segment_dir {
            LAST_COLUMN - self.column
        } else {
            self.column
        };
        (self.page as usize) << 8 | column as usize
    }

    /// The contrast register, with its ceiling applied. The analog level is not modelled.
    fn set_contrast_level(&mut self, value: u8) {
        self.contrast = value & 0x3F;
        self.dirty = true;
    }

    /// Writes a byte of display memory and steps the column.
    fn write_data(&mut self, value: u8) {
        if self.set_contrast {
            self.set_contrast = false;
            self.set_contrast_level(value & 0x3F);
            return;
        }
        let address = self.address();
        self.data[address] = value;
        self.column = (self.column + 1).min(LAST_COLUMN);
        self.require_dummy = true;
        self.dirty = true;
    }

    /// Handles the controller's command byte, the subset upstream implements.
    fn write_command(&mut self, command: u8) {
        match command {
            // Set the column's low nibble.
            0x00..=0x0F => {
                if !self.read_modify {
                    self.column = (self.column & 0xF0) | (command & 0x0F);
                    self.require_dummy = true;
                }
            }
            // Set the column's high nibble.
            0x10..=0x1F => {
                if !self.read_modify {
                    self.column = (self.column & 0x0F) | ((command & 0x0F) << 4);
                    self.require_dummy = true;
                }
            }
            // Set the first scan line shown, which wraps.
            0x40..=0x7F => {
                self.start_line = command - 0x40;
                self.dirty = true;
            }
            // The next write sets the contrast.
            0x81 => self.set_contrast = true,
            // Segment driver direction: normal, then reversed.
            0xA0 => {
                self.segment_dir = false;
                self.dirty = true;
            }
            0xA1 => {
                self.segment_dir = true;
                self.dirty = true;
            }
            // The contrast ceiling.
            0xA2 => {
                self.max_contrast = false;
                self.set_contrast_level(self.contrast);
            }
            0xA3 => {
                self.max_contrast = true;
                self.set_contrast_level(self.contrast);
            }
            // Every pixel on.
            0xA4 => {
                self.set_all = false;
                self.dirty = true;
            }
            0xA5 => {
                self.set_all = true;
                self.dirty = true;
            }
            // Every pixel inverted.
            0xA6 => {
                self.invert_all = false;
                self.dirty = true;
            }
            0xA7 => {
                self.invert_all = true;
                self.dirty = true;
            }
            // Display off, then on.
            0xAE => {
                self.display_on = false;
                self.dirty = true;
            }
            0xAF => {
                self.display_on = true;
                self.dirty = true;
            }
            // Set the page, each eight rows high.
            0xB0..=0xB8 => self.page = command & 0x0F,
            // Row order: 0-63, then 63-0.
            0xC0..=0xC7 => {
                self.row_order = false;
                self.dirty = true;
            }
            0xC8..=0xCF => {
                self.row_order = true;
                self.dirty = true;
            }
            // Start a read-modify-write run: the column stays put until it ends.
            0xE0 => {
                self.read_modify = true;
                self.rmw_column = self.column;
            }
            // Reset.
            0xE2 => {
                self.set_contrast = false;
                self.set_contrast_level(0x20);
                self.column = 0;
                self.start_line = 0;
                self.segment_dir = false;
                self.max_contrast = false;
                self.set_all = false;
                self.invert_all = false;
                self.display_on = false;
                self.page = 0;
                self.row_order = false;
                self.read_modify = false;
                self.require_dummy = true;
                self.rmw_column = 0;
            }
            // End the read-modify-write run and go back to where it started.
            0xEE => {
                self.read_modify = false;
                self.column = self.rmw_column;
            }
            // Every other command is a no-op, as upstream leaves the unimplemented ones.
            _ => {}
        }
    }
}

impl Default for Lcd {
    fn default() -> Lcd {
        Lcd::new()
    }
}
