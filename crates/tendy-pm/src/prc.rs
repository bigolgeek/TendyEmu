// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/MinxPRC.c.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2015  JustBurn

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

//! The PRC, the programmable refresh controller, and the picture it composes.
//!
//! The PRC is a small video chip with its own clock: a 32-bit counter in 8.24 fixed point
//! advances 16,777,216 ticks per sample, a sample is 855 CPU cycles (so the counter adds 19,622
//! per cycle), and a frame is 65 samples — about 55,576 cycles, or 71.97 Hz on the 4 MHz clock.
//! Each frame it crosses three marks. At `$18` it composes an image into RAM (the tile map, then
//! the sprites); at `$39` it copies that image into the LCD controller; at `$42` the frame ends, it
//! raises the frame interrupt and the screen refreshes. A rate divider (`$81`) lets a game compose
//! every second, third, fourth, sixth, eighth, ninth or twelfth frame and show the same picture in
//! between.
//!
//! The composed image is not a private buffer: it is the first 768 bytes of RAM, eight pages of 96
//! columns with one bit per pixel, bit `y & 7` of byte `(y >> 3) * 96 + x`. A game that wants to
//! draw by hand writes those bytes and leaves the PRC in copy-only mode. The sprite table (24
//! four-byte entries ending at `$1300`) and the tile map (`$1360` up) live in RAM too.
//!
//! Only the mono path is here. PokeMini also has a four- and eight-colour PRC for the colour
//! add-on; the spec refuses `.minc` cartridges in v1, so those layers stay out.

use crate::cpu::Bus;
use crate::irq::Irq;
use crate::lcd::Lcd;

/// First byte of the composed frame in RAM: 96x64 bits, eight pages of 96 bytes.
pub const FRAME_BUFFER: u32 = 0x1000;
/// The composed frame is 768 bytes: 96 columns by 64 rows, one bit per pixel.
pub const FRAME_LEN: usize = 96 * 64 / 8;
/// The sprite table: 24 entries of four bytes, read from the top down.
pub const SPRITE_TABLE: u32 = 0x1300;
/// The sprite table ends, and the tile map begins, here.
pub const TILE_MAP: u32 = SPRITE_TABLE + 24 * 4;

/// Ticks of the frame counter per CPU cycle: upstream computes `(16,777,216 + 427) / 855`, which
/// is 19,622 — one sample period per 855 cycles.
const TIMER_INC: u32 = 16_777_216 / 855;
/// The counter's top byte at which the tile map and sprites are composed.
const MARK_RENDER: u32 = 0x1800_0000;
/// The counter's top byte at which the frame is copied into the LCD.
const MARK_COPY: u32 = 0x3900_0000;
/// The counter at which the frame ends, the screen refreshes and the divider interrupt fires.
const MARK_END: i32 = 0x4200_0000;
/// Where the counter restarts: one tick above zero, so a frame is always longer than zero.
const COUNT_START: i32 = 0x0100_0000;

/// The PRC's copy-complete interrupt.
const IRQ_COPY: u8 = 0x03;
/// The PRC's frame-divider interrupt.
const IRQ_DIVIDER: u8 = 0x04;

/// What [`Prc::state`] carries: the eleven registers, the frame counter, the typematic divider and
/// the derived addresses and map shape (`04-pokemon-mini.md` §7).
pub const STATE_LEN: usize = 32;

/// What the PRC reports about a frame that just ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refresh {
    /// True when this frame composed and copied a picture, false when the rate divider skipped it.
    pub rendered: bool,
}

/// The PRC registers, and the state they drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prc {
    /// `$80`: the stage byte, masked to its low six bits as upstream stores it.
    stage: u8,
    /// `$81`: the rate byte. The low nibble is the divider setting, the high nibble counts frames.
    rate: u8,
    /// `$82`-`$84`: the tile data base, low, middle and high byte.
    map_lo: u8,
    map_mid: u8,
    map_hi: u8,
    /// `$85`-`$86`: the vertical and horizontal scroll, in pixels.
    scroll_y: u8,
    scroll_x: u8,
    /// `$87`-`$89`: the sprite data base, low, middle and high byte.
    spr_lo: u8,
    spr_mid: u8,
    spr_hi: u8,
    /// `$8A` reads the top byte of the counter; the rest is derived state.
    count: i32,
    /// Where the tile bytes are read from.
    bg_base: u32,
    /// Where the sprite tiles are read from.
    spr_base: u32,
    /// Zero when the PRC is off, one for copy only, two for compose and copy.
    mode: u8,
    /// How many frames the divider waits for, in units of `0x10`.
    rate_match: u8,
    /// The picture's origin, in pixels, which the scroll bytes move.
    map_px: u8,
    map_py: u8,
    /// The tile map's size, in tiles.
    map_tw: u8,
    map_th: u8,
    /// Which mark of the frame has been passed: 0 none, 1 composed, 2 copied.
    state: u8,
}

impl Prc {
    /// A PRC out of reset, as `MinxPRC_Reset` leaves it: the register file at its power-on bytes
    /// (`$81` reads `$07`, as `PokeMini.c`'s I/O table has it) and the divider at one skipped frame.
    pub fn new() -> Prc {
        Prc {
            stage: 0x00,
            rate: 0x07,
            map_lo: 0x00,
            map_mid: 0x00,
            map_hi: 0x00,
            scroll_y: 0x00,
            scroll_x: 0x00,
            spr_lo: 0x00,
            spr_mid: 0x00,
            spr_hi: 0x00,
            count: 0,
            bg_base: 0,
            spr_base: 0,
            mode: 0,
            rate_match: 0x10,
            map_px: 0,
            map_py: 0,
            map_tw: 0,
            map_th: 0,
            state: 0,
        }
    }

    /// The register block, `$80`-`$8A`.
    pub const fn handles(reg: u8) -> bool {
        reg >= 0x80 && reg <= 0x8A
    }

    /// The tile map's shape, in tiles, from the stage byte's top two bits. Upstream's table
    /// offers four shapes, each exactly the panel's 96x64 pixels: 12x16, 16x12, 24x8 and 24x16.
    pub const fn map_size(stage: u8) -> (u8, u8) {
        match stage & 0x30 {
            0x00 => (12, 16),
            0x10 => (16, 12),
            0x20 => (24, 8),
            _ => (24, 16),
        }
    }

    /// Reads one of the PRC's registers.
    pub fn read_reg(&self, reg: u8) -> u8 {
        match reg {
            0x80 => self.stage,
            0x81 => self.rate,
            0x82 => self.map_lo,
            0x83 => self.map_mid,
            0x84 => self.map_hi,
            0x85 => self.scroll_y,
            0x86 => self.scroll_x,
            0x87 => self.spr_lo,
            0x88 => self.spr_mid,
            0x89 => self.spr_hi,
            0x8A => (self.count as u32 >> 24) as u8,
            _ => 0,
        }
    }

    /// Writes one of the PRC's registers, with the side effects upstream gives it.
    pub fn write_reg(&mut self, reg: u8, value: u8) {
        match reg {
            0x80 => {
                self.stage = value & 0x3F;
                self.mode = if value & 0x08 != 0 {
                    if value & 0x06 != 0 { 2 } else { 1 }
                } else {
                    0
                };
                let (map_tw, map_th) = Self::map_size(value);
                self.map_tw = map_tw;
                self.map_th = map_th;
            }
            0x81 => {
                // Only the low nibble is the divider; the high nibble is the frame count, which a
                // write leaves alone unless the divider setting itself changed.
                if (self.rate & 0x0E) != (value & 0x0E) {
                    self.rate = value & 0x0F;
                } else {
                    self.rate = (self.rate & 0xF0) | (value & 0x0F);
                }
                self.rate_match = match value & 0x0E {
                    0x00 => 0x20,
                    0x02 => 0x50,
                    0x04 => 0x80,
                    0x06 => 0xB0,
                    0x08 => 0x10,
                    0x0A => 0x30,
                    0x0C => 0x50,
                    _ => 0x70,
                };
            }
            0x82 => {
                self.map_lo = value & 0xF8;
                self.bg_base = (self.bg_base & 0x1FFF00) | self.map_lo as u32;
            }
            0x83 => {
                self.map_mid = value;
                self.bg_base = (self.bg_base & 0x1F00FF) | ((self.map_mid as u32) << 8);
            }
            0x84 => {
                self.map_hi = value & 0x1F;
                self.bg_base = (self.bg_base & 0x00FFFF) | ((self.map_hi as u32) << 16);
            }
            0x85 => {
                self.scroll_y = value & 0x7F;
                // The image can only be scrolled while the map is taller than the screen.
                if (self.scroll_y as i32) <= (self.map_th as i32 * 8 - 64) {
                    self.map_py = self.scroll_y;
                }
            }
            0x86 => {
                self.scroll_x = value & 0x7F;
                // Same for the width: the map must be wider than 96 pixels.
                if (self.scroll_x as i32) <= (self.map_tw as i32 * 8 - 96) {
                    self.map_px = self.scroll_x;
                }
            }
            0x87 => {
                self.spr_lo = value & 0xC0;
                self.spr_base = (self.spr_base & 0x1FFF00) | self.spr_lo as u32;
            }
            0x88 => {
                self.spr_mid = value;
                self.spr_base = (self.spr_base & 0x1F00FF) | ((self.spr_mid as u32) << 8);
            }
            0x89 => {
                self.spr_hi = value & 0x1F;
                self.spr_base = (self.spr_base & 0x00FFFF) | ((self.spr_hi as u32) << 16);
            }
            // `$8A` is the counter's top byte, and the counter is read-only.
            _ => {}
        }
    }

    /// The whole controller as bytes for a save state (`04-pokemon-mini.md` §7 allots it 128;
    /// the eleven registers, the frame counter and the derived state need 32).
    pub fn state(&self) -> [u8; STATE_LEN] {
        let mut out = [0u8; STATE_LEN];
        out[0] = self.stage;
        out[1] = self.rate;
        out[2] = self.map_lo;
        out[3] = self.map_mid;
        out[4] = self.map_hi;
        out[5] = self.scroll_y;
        out[6] = self.scroll_x;
        out[7] = self.spr_lo;
        out[8] = self.spr_mid;
        out[9] = self.spr_hi;
        out[10] = self.mode;
        out[11] = self.rate_match;
        out[12] = self.map_px;
        out[13] = self.map_py;
        out[14] = self.map_tw;
        out[15] = self.map_th;
        out[16] = self.state;
        out[17..21].copy_from_slice(&self.count.to_le_bytes());
        out[21..25].copy_from_slice(&self.bg_base.to_le_bytes());
        out[25..29].copy_from_slice(&self.spr_base.to_le_bytes());
        out
    }

    /// Restores what [`Prc::state`] wrote, or `false` when a byte names something the controller
    /// cannot be. The fields are put back whole rather than replayed through [`Prc::write_reg`],
    /// because a register write has side effects the saved values already carry.
    pub fn load_state(&mut self, state: &[u8]) -> bool {
        let Some(state) = state.get(..STATE_LEN) else {
            return false;
        };
        if state[10] > 2 || state[16] > 2 {
            return false;
        }
        self.stage = state[0] & 0x3F;
        self.rate = state[1];
        self.map_lo = state[2];
        self.map_mid = state[3];
        self.map_hi = state[4];
        self.scroll_y = state[5];
        self.scroll_x = state[6];
        self.spr_lo = state[7];
        self.spr_mid = state[8];
        self.spr_hi = state[9];
        self.mode = state[10];
        self.rate_match = state[11];
        self.map_px = state[12];
        self.map_py = state[13];
        self.map_tw = state[14];
        self.map_th = state[15];
        self.state = state[16];
        self.count = i32::from_le_bytes([state[17], state[18], state[19], state[20]]);
        self.bg_base = u32::from_le_bytes([state[21], state[22], state[23], state[24]]);
        self.spr_base = u32::from_le_bytes([state[25], state[26], state[27], state[28]]);
        true
    }

    /// Advances the frame counter by the cycles the CPU just ran, and does whatever mark it passes.
    ///
    /// Returns the refresh when the frame ended, so the caller can pace itself; the LCD is already
    /// refreshed by then, and the frame interrupt is raised. Upstream calls this after every
    /// instruction, and the caller must keep its steps short: a step wider than a mark's 256-count
    /// window would jump over the compose or copy.
    pub fn sync<B: Bus>(
        &mut self,
        cycles: u32,
        bus: &mut B,
        lcd: &mut Lcd,
        irq: &mut Irq,
    ) -> Option<Refresh> {
        self.count = self
            .count
            .wrapping_add(TIMER_INC.wrapping_mul(cycles) as i32);

        if (self.rate & 0xF0) >= self.rate_match {
            // A frame the divider let through: compose, copy, then end.
            if self.count < MARK_RENDER as i32 {
                self.state = 0;
            } else if (self.count as u32) & 0xFF00_0000 == MARK_RENDER {
                if self.state == 1 {
                    return None;
                }
                if self.mode == 2 {
                    self.render(bus);
                    self.state = 1;
                }
            } else if (self.count as u32) & 0xFF00_0000 == MARK_COPY {
                if self.state == 2 {
                    return None;
                }
                if self.mode != 0 {
                    self.copy_to_lcd(bus, lcd);
                    irq.raise(IRQ_COPY);
                    self.state = 2;
                }
            } else if self.count >= MARK_END {
                self.rate &= 0x0F;
                self.count = COUNT_START;
                irq.raise(IRQ_DIVIDER);
                lcd.refresh();
                return Some(Refresh { rendered: true });
            }
        } else if self.count >= MARK_END {
            // A skipped frame: nothing is composed or copied, and the divider counts up.
            self.rate = self.rate.wrapping_add(0x10);
            self.count = COUNT_START;
            lcd.refresh();
            return Some(Refresh { rendered: false });
        }

        None
    }

    /// Composes the picture the stage byte asks for: the tile map, then the sprites over it.
    fn render<B: Bus>(&mut self, bus: &mut B) {
        if self.stage & 0x02 != 0 {
            self.render_background(bus);
        }
        if self.stage & 0x04 != 0 {
            self.render_sprites(bus);
        }
    }

    /// Draws the tile map into the frame buffer, scrolling it by the map origin.
    fn render_background<B: Bus>(&mut self, bus: &mut B) {
        let mut out = FRAME_BUFFER;
        let mut last_index = None;
        let mut top_addr = FRAME_BUFFER;
        let mut bottom_addr = FRAME_BUFFER;

        for page in 0..8u32 {
            let y = (page << 3) + self.map_py as u32;
            for x in 0..96u32 {
                let column = x + self.map_px as u32;
                let index = TILE_MAP + (y >> 3) * self.map_tw as u32 + (column >> 3);
                // The tile under the cursor changes once per eight columns; its two halves are
                // cached, as upstream does, because the map read is the expensive part.
                if last_index != Some(index) {
                    top_addr = self.bg_base + bus.read(index) as u32 * 8;
                    bottom_addr = self.bg_base + bus.read(index + self.map_tw as u32) as u32 * 8;
                    last_index = Some(index);
                }

                // One byte of the frame buffer is eight rows of one column, so the tile row the
                // cursor is on picks the shift: the tile above contributes its lower bits, the
                // tile below its upper ones.
                let shift = y & 7;
                let top = bus.read(top_addr + (column & 7)) as u16;
                let bottom = bus.read(bottom_addr + (column & 7)) as u16;
                let mut data = ((top >> shift) | (bottom << (8 - shift))) as u8;
                if self.stage & 0x01 != 0 {
                    data = !data;
                }
                bus.write(out, data);
                out += 1;
            }
        }
    }

    /// Draws the 24 sprites over the frame buffer, last entry first so entry zero ends on top.
    fn render_sprites<B: Bus>(&mut self, bus: &mut B) {
        let mut addr = TILE_MAP;
        while addr > SPRITE_TABLE {
            addr -= 1;
            let config = bus.read(addr);
            addr -= 1;
            let tile = bus.read(addr) as u32 * 8;
            addr -= 1;
            let y = (bus.read(addr) & 0x7F) as i32 - 16;
            addr -= 1;
            let x = (bus.read(addr) & 0x7F) as i32 - 16;

            // Bit 3 is "this entry is a sprite"; the rest are the two flips and an invert.
            if config & 0x08 != 0 {
                let flip_x = if config & 0x01 != 0 { 8 } else { 0 };
                let flip_y = if config & 0x02 != 0 { 8 } else { 0 };
                // A sprite is four 8x8 tiles: data at +2/+3/+6/+7, the mask at +0/+1/+4/+5.
                self.draw_sprite(bus, config, x + flip_x, y + flip_y, tile + 2, tile);
                self.draw_sprite(bus, config, x + flip_x, y + 8 - flip_y, tile + 3, tile + 1);
                self.draw_sprite(bus, config, x + 8 - flip_x, y + flip_y, tile + 6, tile + 4);
                self.draw_sprite(
                    bus,
                    config,
                    x + 8 - flip_x,
                    y + 8 - flip_y,
                    tile + 7,
                    tile + 5,
                );
            }
        }
    }

    /// Draws one 8x8 quadrant of a sprite, clipped to the screen and shifted to the sprite's row.
    fn draw_sprite<B: Bus>(
        &mut self,
        bus: &mut B,
        config: u8,
        mut x: i32,
        y: i32,
        draw_tile: u32,
        mask_tile: u32,
    ) {
        if !(-7..96).contains(&x) || !(-7..64).contains(&y) {
            return;
        }

        // The frame buffer address of the quadrant's top row; a sprite above the screen starts with
        // a negative row, which the page shift below turns into the previous page.
        let mut vaddr = FRAME_BUFFER as i32 + ((y >> 3) * 96) + x;

        // The rows of the page the sprite starts in.
        if y >= 0 {
            for column in 0..8i32 {
                if (0..96).contains(&x) {
                    self.blit_for_row(
                        bus,
                        config,
                        vaddr + column,
                        y,
                        column,
                        draw_tile,
                        mask_tile,
                        false,
                    );
                }
                x += 1;
            }
            x -= 8;
        }

        // The rest of the quadrant, one page down: only when the sprite does not start on a page
        // boundary and the next page is still on screen.
        vaddr += 96;
        if y < 56 && (y & 7) != 0 {
            for column in 0..8i32 {
                if (0..96).contains(&x) {
                    self.blit_for_row(
                        bus,
                        config,
                        vaddr + column,
                        y,
                        column,
                        draw_tile,
                        mask_tile,
                        true,
                    );
                }
                x += 1;
            }
        }
    }

    /// Blends one sprite column with the frame buffer: the mask keeps the background, the data
    /// replaces it, and the sprite's row within the page picks the shift in both directions.
    #[allow(clippy::too_many_arguments)]
    fn blit_for_row<B: Bus>(
        &mut self,
        bus: &mut B,
        config: u8,
        vaddr: i32,
        y: i32,
        column: i32,
        draw_tile: u32,
        mask_tile: u32,
        lower_half: bool,
    ) {
        let source = if config & 0x01 != 0 {
            7 - column
        } else {
            column
        } as u32;
        let mut data = bus.read(self.spr_base + draw_tile * 8 + source);
        let mut mask = bus.read(self.spr_base + mask_tile * 8 + source);
        if config & 0x02 != 0 {
            data = data.reverse_bits();
            mask = mask.reverse_bits();
        }
        if config & 0x04 != 0 {
            data = !data;
        }

        let background = bus.read(vaddr as u32) as u32;
        let data = data as u32;
        let mask = mask as u32;
        let fine = (y & 7) as u32;
        // The frame buffer byte holds eight rows, so the sprite's row within the page decides the
        // shift. The same blend runs twice per quadrant: once for the page the sprite starts in,
        // and once for the page below, where the shifts run the other way.
        let blended = if lower_half {
            (background & ((mask >> (8 - fine)) | (0xFF << fine))) | ((data & !mask) >> (8 - fine))
        } else {
            (background & ((mask << fine) | (0xFF >> (8 - fine)))) | ((data & !mask) << fine)
        };
        bus.write(vaddr as u32, blended as u8);
    }

    /// Copies the frame buffer into the LCD, which shows it on the next refresh.
    fn copy_to_lcd<B: Bus>(&mut self, bus: &mut B, lcd: &mut Lcd) {
        let mut frame = [0u8; FRAME_LEN];
        for (offset, byte) in frame.iter_mut().enumerate() {
            *byte = bus.read(FRAME_BUFFER + offset as u32);
        }
        lcd.write_frame(&frame);
    }
}

impl Default for Prc {
    fn default() -> Prc {
        Prc::new()
    }
}
