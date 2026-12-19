// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/gpu/.
//
// Upstream notice (src/core/gpu/gpu.cpp at that commit):
//
//     Copyright 2019-2026 Hydr8gon
//
//     This file is part of NooDS.
//
//     NooDS is free software: you can redistribute it and/or modify it
//     under the terms of the GNU General Public License as published by
//     the Free Software Foundation, either version 3 of the License, or
//     (at your option) any later version.
//
//     NooDS is distributed in the hope that it will be useful, but
//     WITHOUT ANY WARRANTY; without even the implied warranty of
//     MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
//     General Public License for more details.
//
//     You should have received a copy of the GNU General Public License
//     along with NooDS. If not, see <https://www.gnu.org/licenses/>.
//! The video hardware: two 2D engines, the VRAM they draw from, display capture and the two-screen
//! frame (`05-ds.md` §6).
//!
//! The engines draw into their own 256×192 pictures; at the end of a frame those are stacked, top
//! screen then bottom, into one 256×384 RGBA picture. Which engine is on top is `POWCNT1` bit 15:
//! set means Engine A draws to the upper screen.
//!
//! NooDS runs the engines on a thread and queues finished frames. TendyEmu is single-threaded and
//! asks for the picture between frames, so the queue is gone: `draw_line` is called as the raster
//! reaches a line and `compose` when the frame ends.

mod three_d;
mod two_d;
mod vram;
mod raster;

use std::collections::VecDeque;

pub use raster::Raster;
pub use three_d::{Polygon, Request, ThreeD, Vertex};
pub use two_d::{HEIGHT, TwoD, WIDTH};
pub use vram::{VRAM_LEN, Vram};

use crate::bus::Side;

/// `DISPCAPCNT`: the display capture's size, source, destination and blend factors.
const DISPCAPCNT: usize = 0x064;
/// `DISP_MMEM_FIFO`: Engine A's main-memory display FIFO, written a 32-bit word at a time.
pub const DISP_MMEM_FIFO: usize = 0x068;
/// `POWCNT1`: bit 0 the LCDs, bit 15 which screen Engine A draws to.
const POWCNT1: usize = 0x304;
/// `VRAMCNT_A`: nine registers, one per bank.
const VRAMCNT: usize = 0x240;
/// `VCOUNT` on Engine A's page.
const VCOUNT: usize = 0x006;
/// `DISPSTAT`, whose low three bits are live flags rather than storage.
const DISPSTAT: usize = 0x004;
/// The geometry engine's command FIFO: sixteen words at `$04000400`, which the ARM7's page uses
/// for its sound registers instead.
const GXFIFO: usize = 0x400;
const GXFIFO_END: usize = 0x440;
/// The geometry engine's direct command ports, `$04000440` to `$040005CB`: one command per port,
/// four bytes apart.
const COMMAND_START: usize = 0x440;
const COMMAND_END: usize = 0x5CC;
/// `GXSTAT`, the geometry engine's status word at `$04000600`, and the result registers it reports.
const GXSTAT: usize = 0x600;
const GXSTAT_END: usize = 0x604;
/// `DISP3DCNT`: the 3D layer's textures, shading, alpha, anti-aliasing, edge marking and fog.
const DISP3DCNT: usize = 0x060;
/// The 3D engine's other display registers: `EDGE_COLOR` at `$04000330`, then the clear, fog and
/// toon registers up to `$040003BF`. The last word is `TOON_TABLE[31]`.
const THREE_D_START: usize = 0x330;
const THREE_D_END: usize = 0x3C0;

/// One screen, which is what a 2D engine draws.
pub const SCREEN_WIDTH: usize = 256;
pub const SCREEN_HEIGHT: usize = 192;

/// Two screens stacked, one 32-bit RGBA pixel each.
pub const FRAME_WIDTH: usize = 256;
pub const FRAME_HEIGHT: usize = 384;
pub const FRAME_BYTES: usize = FRAME_WIDTH * FRAME_HEIGHT * 4;

/// Set on a 3D pixel: an 18-bit colour with a real alpha channel rather than a 15-bit colour.
pub(crate) const IS_3D: u32 = 1 << 26;

/// The video hardware of a Nintendo DS.
pub struct Gpu {
    pub vram: Vram,
    /// Engine A, then Engine B.
    pub two_d: [TwoD; 2],
    /// Both engines' palettes: Engine A's 512 bytes, then Engine B's.
    palette: Box<[u8]>,
    /// Both engines' OAM: 128 objects of eight bytes each, Engine A first.
    oam: Box<[u8]>,
    /// `DISPSTAT`'s written half, per CPU (the ARM9's, then the ARM7's): the interrupt enables
    /// and the match value. Each CPU reads and writes its own at `$04000004`.
    disp_stat: [u16; 2],
    /// The line the raster is on, 0 to 262.
    vcount: u16,
    disp_cap_cnt: u32,
    pow_cnt1: u16,
    /// Set while a capture is walking down the frame.
    capturing: bool,
    /// The main-memory display FIFO (`DISP_MMEM_FIFO`): a 16-pixel ring, two pixels per 32-bit
    /// write, sampled eight pixels at a time for the line being drawn (melonDS's model of the
    /// display side; GBATEK names the register, the 4-word DMA burst and the 256×192 bitmap).
    disp_fifo: [u16; 16],
    disp_fifo_write: u8,
    disp_fifo_read: u8,
    /// The 256 pixels the FIFO supplied to the current line, read by main-memory display and by
    /// capture source B alike.
    disp_fifo_line: [u16; WIDTH],
    /// The frame as the front end sees it: 256×384 RGBA, top screen then bottom.
    pixels: Box<[u8]>,
    /// The geometry engine, whose polygon list the rasterizer draws from.
    three_d: ThreeD,
    /// The rasterizer: the polygon list turned into pixels.
    raster: Raster,
    /// Bytes of a 32-bit write to one of the geometry engine's word ports, being gathered.
    word: [u8; 4],
    /// Command words a CPU or DMA wrote to a full FIFO, waiting for room in arrival order.
    pending_geometry: VecDeque<PendingGeometry>,
}

/// A word held back by the geometry FIFO's full back-pressure. GBATEK, *DS 3D Geometry Commands*:
/// "If the FIFO is full, then a wait is generated until data is removed from the FIFO, ie. the
/// STR opcode gets freezed".
#[derive(Clone, Copy)]
enum PendingGeometry {
    /// A word for `$04000400`.
    Fifo(u32),
    /// A word for one of the direct command ports: the command byte and its parameter.
    Direct(u8, u32),
}

impl Gpu {
    pub fn new() -> Gpu {
        let mut pixels = vec![0; FRAME_BYTES].into_boxed_slice();
        // The picture starts black but opaque, as a frame with no video yet would be.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 0xFF;
        }
        Gpu {
            vram: Vram::new(),
            two_d: [TwoD::new(0), TwoD::new(1)],
            palette: vec![0; 0x800].into_boxed_slice(),
            oam: vec![0; 0x800].into_boxed_slice(),
            disp_stat: [0; 2],
            vcount: 0,
            disp_cap_cnt: 0,
            pow_cnt1: 0,
            capturing: false,
            disp_fifo: [0; 16],
            disp_fifo_write: 0,
            disp_fifo_read: 0,
            disp_fifo_line: [0; WIDTH],
            pixels,
            three_d: ThreeD::new(),
            raster: Raster::new(),
            word: [0; 4],
            pending_geometry: VecDeque::new(),
        }
    }

    /// The finished 256×384 picture, RGBA with the alpha byte at 255.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Sets `POWCNT1` to the value the boot path leaves after power-on.
    pub fn set_pow_cnt1(&mut self, value: u16) {
        self.pow_cnt1 = value;
    }

    /// The raster reaches `line`: the engines draw it, then a capture takes a copy if one is
    /// running. Lines past 191 are V-Blank and draw nothing.
    pub fn set_vcount(&mut self, line: u16) {
        self.vcount = line;
    }

    /// Pushes one 32-bit store to `DISP_MMEM_FIFO`: low halfword then high halfword, two pixels
    /// into the FIFO ring. GBATEK, *DS Video Capture and Main Memory Display Mode*: the FIFO
    /// takes "4 words (8 pixels) at a time, each pixel is a 15bit RGB value (the upper bit, bit15,
    /// is unused)". Only 32-bit stores push pixels: 8/16-bit writes do not, and reads return
    /// generic storage.
    pub fn write_disp_fifo(&mut self, value: u32) {
        let at = usize::from(self.disp_fifo_write);
        self.disp_fifo[at] = value as u16;
        self.disp_fifo[(at + 1) % self.disp_fifo.len()] = (value >> 16) as u16;
        self.disp_fifo_write = ((at + 2) % self.disp_fifo.len()) as u8;
    }

    /// Samples eight pixels from the FIFO ring into the current line: one display step, paired
    /// with one DMA request in `boot` (GBATEK: the FIFO delivers 4 words, 8 pixels).
    pub fn sample_disp_fifo(&mut self, x: usize) {
        debug_assert!(x + 8 <= WIDTH);
        let len = self.disp_fifo.len();
        let mut at = usize::from(self.disp_fifo_read);
        for pixel in &mut self.disp_fifo_line[x..x + 8] {
            *pixel = self.disp_fifo[at];
            at = (at + 1) % len;
        }
        self.disp_fifo_read = at as u8;
    }

    /// The FIFO's read and write pointers restart at V-Blank, line 192.
    pub fn reset_disp_fifo(&mut self) {
        self.disp_fifo_read = 0;
        self.disp_fifo_write = 0;
    }

    /// One CPU's `DISPSTAT`: the interrupt enables (bits 3 to 5) and the V-Counter match value
    /// (bits 8 to 15 and bit 7 as the ninth bit).
    pub fn disp_stat(&self, side: Side) -> u16 {
        self.disp_stat[side.index()]
    }

    /// `DISPSTAT`'s live flag bits for one CPU's written half: bit 0 is V-Blank's level, bit 2
    /// the V-Counter match. LYC is nine bits, the high byte and bit 7 as bit 8 (GBATEK, *DS
    /// Video*).
    fn disp_stat_flags(&self, stored: u16) -> u16 {
        let vblank = (self.vcount >= SCREEN_HEIGHT as u16) as u16;
        let lyc = (stored >> 8) | ((stored & 0x80) << 1);
        let match_flag = (self.vcount == lyc) as u16;
        vblank | match_flag << 2
    }

    /// Draws one visible line of both engines, and captures it when a capture is running.
    pub fn draw_line(&mut self, line: usize) {
        // The affine reference points restart at the top of every frame.
        if line == 0 {
            self.two_d[0].reload_registers();
            self.two_d[1].reload_registers();
        }

        // The 3D picture is drawn one visible line at a time as the 2D engine reaches each line,
        // under the 3D display registers as they stand: SWAP_BUFFERS does not swap them (GBATEK,
        // *DS 3D Overview*: "Rendering is done scanline-by-scanline"; the rendering control
        // registers "are not swapped (so that values must be kept intact during rendering,
        // too)"). Raw-3D capture (bit 24) needs the picture even while BG0 3D is not displayed,
        // unless bits 29-30 pick source B alone (1): source A is then never read.
        let source_b_only = (self.disp_cap_cnt & 0x6000_0000) >> 29 == 1;
        let raw_3d_capture = self.disp_cap_cnt & (1 << 31) != 0
            && self.disp_cap_cnt & (1 << 24) != 0
            && !source_b_only;
        let want_3d = self.two_d[0].disp_cnt() & (1 << 3) != 0 || raw_3d_capture;
        if line == 0 {
            if (self.raster.dirty() || self.raster.stale()) && want_3d {
                let Gpu {
                    raster,
                    three_d,
                    vram,
                    ..
                } = self;
                raster.start_frame(three_d.polygons(), three_d.vertices());
                raster.render_line(0, three_d.polygons(), three_d.vertices(), vram);
            } else {
                self.raster.skip_frame();
            }
        } else if want_3d
            && (self.raster.stale() || (self.raster.dirty() && !self.raster.drawing()))
        {
            // Raw-3D capture switched on after line 0, or a state load left the raster buffers
            // from another machine/frame: start a frame and draw the lines up to this one, so
            // the capture sees the current picture instead of a stale or empty buffer.
            let Gpu {
                raster,
                three_d,
                vram,
                ..
            } = self;
            raster.start_frame(three_d.polygons(), three_d.vertices());
            for at in 0..=line {
                raster.render_line(at, three_d.polygons(), three_d.vertices(), vram);
            }
        } else if self.raster.drawing() {
            let Gpu {
                raster,
                three_d,
                vram,
                ..
            } = self;
            raster.render_line(line, three_d.polygons(), three_d.vertices(), vram);
        }

        for engine in 0..2 {
            let Gpu {
                vram,
                two_d,
                palette,
                oam,
                raster,
                disp_fifo_line,
                ..
            } = self;
            let mem = two_d::Mem {
                engine,
                vram,
                palette: &palette[engine * 0x400..engine * 0x400 + 0x400],
                oam: &oam[engine * 0x400..engine * 0x400 + 0x400],
                three_d: if engine == 0 {
                    Some(raster.line(line))
                } else {
                    None
                },
                disp_fifo: if engine == 0 {
                    Some(&disp_fifo_line[..])
                } else {
                    None
                },
            };
            two_d[engine].draw_scanline(&mem, line);
        }

        // A capture requested for this frame starts on its first line.
        if line == 0 && self.disp_cap_cnt & (1 << 31) != 0 {
            self.capturing = true;
        }
        if self.capturing {
            self.capture_line(line);
            // GBATEK, *DS Video Capture*: "the capture enable/busy bit is then automatically
            // cleared (in line 192, regardless of the capture size)".
            if line + 1 == SCREEN_HEIGHT {
                self.capturing = false;
                self.disp_cap_cnt &= !(1 << 31);
            }
        }
    }

    /// Takes one line of a display capture into VRAM (GBATEK, *DS Video Capture*).
    fn capture_line(&mut self, line: usize) {
        // Width and height by the size field: 128×128, 256×64, 256×128 or 256×192. Smaller sizes
        // "capture the upper-left portion of the screen", so both sources keep a 256-pixel screen
        // stride while the destination packs `width` pixels a line.
        const SIZES: [u16; 8] = [128, 128, 256, 64, 256, 128, 256, 192];
        let size = ((self.disp_cap_cnt >> 19) & 0x6) as usize;
        let (width, height) = (u32::from(SIZES[size]), u32::from(SIZES[size + 1]));
        if line as u32 >= height {
            return;
        }

        // Destination block: bits 16-17 select 128 KiB blocks (0x2_0000 each); the write offset
        // (bits 18-19) and the VRAM read offset are 32 KiB steps.
        let base = 0x0680_0000 + ((self.disp_cap_cnt & 0x0003_0000) >> 16) * 0x2_0000;
        let write_at = ((self.disp_cap_cnt & 0x000C_0000) >> 3) + line as u32 * width * 2;

        // VRAM source B: "VRAM Read Block ... is selected in DISPCNT Bits 18-19"; "In VRAM
        // Display Mode, the VRAM Read Offset is ignored (zero)". Offsets are 32 KiB steps;
        // rows come from the 256-pixel screen line.
        let disp_cnt = self.two_d[0].disp_cnt();
        let read_base = 0x0680_0000 + ((disp_cnt >> 18) & 0x3) * 0x2_0000;
        let read_offset = if (disp_cnt >> 16) & 0x3 == 2 {
            0
        } else {
            (self.disp_cap_cnt & 0x0C00_0000) >> 11
        };
        let read_at = read_offset + line as u32 * WIDTH as u32 * 2;

        // Source A: the graphics screen's finished line (bit 24 = 0) or the 3D screen's own
        // line (bit 24 = 1), the same selection for source-only and blended captures.
        let mut source_a = [0u32; WIDTH];
        if self.disp_cap_cnt & (1 << 24) != 0 {
            source_a.copy_from_slice(self.raster.line(line));
        } else {
            source_a.copy_from_slice(&self.two_d[0].layers[0]);
        }
        // Source B: VRAM, or the main-memory display FIFO when bit 25 is set.
        let use_fifo = self.disp_cap_cnt & (1 << 25) != 0;

        for i in 0..width {
            let at = base + ((write_at + i * 2) & 0x1FFFF);
            let color = match (self.disp_cap_cnt & 0x6000_0000) >> 29 {
                // Source A.
                0 => rgb6_to_rgb5(source_a[i as usize]),
                // Source B.
                1 => {
                    if use_fifo {
                        self.disp_fifo_line[i as usize]
                    } else {
                        self.vram
                            .read16(read_base + ((read_at + i * 2) & 0x1FFFF), false)
                    }
                }
                // Blended: Dest_Intensity = ((SrcA_Intensity*SrcA_Alpha*EVA) +
                // (SrcB_Intensity*SrcB_Alpha*EVB)) / 16, with each source's bit 15 as its
                // alpha; Dest_Alpha = (SrcA_Alpha AND EVA>0) OR (SrcB_Alpha AND EVB>0).
                // The division rounds to nearest, `(sum + 8) >> 4`, as melonDS's
                // SoftRenderer::DoCapture does (src/GPU_Soft.cpp, GPU master 2026-12-19).
                _ => {
                    let first = rgb6_to_rgb5(source_a[i as usize]);
                    let second = if use_fifo {
                        self.disp_fifo_line[i as usize]
                    } else {
                        self.vram
                            .read16(read_base + ((read_at + i * 2) & 0x1FFFF), false)
                    };
                    let eva = (self.disp_cap_cnt & 0x1F).min(16);
                    let evb = ((self.disp_cap_cnt >> 8) & 0x1F).min(16);
                    let a_alpha = u32::from(first >> 15) & 1;
                    let b_alpha = u32::from(second >> 15) & 1;
                    let channel = |shift: u32| {
                        let a = u32::from((first >> shift) & 0x1F);
                        let b = u32::from((second >> shift) & 0x1F);
                        ((a * a_alpha * eva + b * b_alpha * evb + 8) >> 4).min(31) as u16
                    };
                    let alpha = u16::from((a_alpha != 0 && eva > 0) || (b_alpha != 0 && evb > 0));
                    (alpha << 15) | (channel(10) << 10) | (channel(5) << 5) | channel(0)
                }
            };
            self.vram.write8(at, color as u8, false);
            self.vram.write8(at + 1, (color >> 8) as u8, false);
        }
    }

    /// The frame is over: stack the two engines' pictures into the output. With the LCDs switched
    /// off the last picture stays, as it does on the hardware.
    pub fn compose(&mut self) {
        if self.pow_cnt1 & 1 == 0 {
            return;
        }
        // `POWCNT1` bit 15: set means Engine A draws to the upper screen.
        let (top, bottom) = if self.pow_cnt1 & (1 << 15) != 0 {
            (0, 1)
        } else {
            (1, 0)
        };
        for (screen, engine) in [top, bottom].into_iter().enumerate() {
            let source = &self.two_d[engine].framebuffer;
            let at = screen * SCREEN_WIDTH * SCREEN_HEIGHT;
            for (i, color) in source.iter().enumerate() {
                let pixel = at + i;
                self.pixels[pixel * 4] = ((color & 0x3F) << 2) as u8;
                self.pixels[pixel * 4 + 1] = (((color >> 6) & 0x3F) << 2) as u8;
                self.pixels[pixel * 4 + 2] = (((color >> 12) & 0x3F) << 2) as u8;
                self.pixels[pixel * 4 + 3] = 0xFF;
            }
        }
    }

    /// A byte of palette RAM, which only 16- and 32-bit writes reach.
    pub fn palette_read(&self, addr: u32, width: u32) -> u32 {
        read_bytes(&self.palette, (addr & 0x7FF) as usize, width)
    }

    pub fn palette_write(&mut self, addr: u32, width: u32, value: u32) {
        if width >= 2 {
            put_bytes(&mut self.palette, (addr & 0x7FF) as usize, width, value);
        }
    }

    /// A byte of object attribute memory, with the same write rule as the palette.
    pub fn oam_read(&self, addr: u32, width: u32) -> u32 {
        read_bytes(&self.oam, (addr & 0x7FF) as usize, width)
    }

    pub fn oam_write(&mut self, addr: u32, width: u32, value: u32) {
        if width >= 2 {
            put_bytes(&mut self.oam, (addr & 0x7FF) as usize, width, value);
        }
    }

    /// A write to a GPU register, as one byte. Returns whether the GPU owns the address, so the
    /// bus can keep storing the byte for read-back.
    pub fn write_io8(&mut self, side: Side, offset: usize, value: u8) -> bool {
        if offset == POWCNT1 || offset == POWCNT1 + 1 {
            if side == Side::Arm9 {
                let shift = 8 * (offset - POWCNT1) as u16;
                let mask = 0x820F & (0xFF << shift);
                self.pow_cnt1 = (self.pow_cnt1 & !mask) | ((u16::from(value) << shift) & mask);
            }
            return true;
        }
        // `DISPSTAT`: one register per CPU, at `$04000004` in its own page. Engine B has none of
        // its own (GBATEK, *DS Video*: "without separate Engine B Ports"). Writable bits: the
        // interrupt enables and the V-Counter match value.
        if offset == DISPSTAT || offset == DISPSTAT + 1 {
            let shift = 8 * (offset - DISPSTAT) as u16;
            let mask = (0xFFu16 << shift) & 0xFFB8;
            let at = side.index();
            self.disp_stat[at] =
                (self.disp_stat[at] & !mask) | ((u16::from(value) << shift) & mask);
            return true;
        }
        // The capture register belongs to Engine A and only the ARM9 reaches it.
        if (DISPACAP_START..DISPACAP_START + 4).contains(&offset) && side == Side::Arm9 {
            let shift = 8 * (offset - DISPACAP_START) as u32;
            let mask = 0xEF3F_1F1F & (0xFF << shift);
            self.disp_cap_cnt = (self.disp_cap_cnt & !mask) | ((u32::from(value) << shift) & mask);
            return true;
        }
        // `VRAMCNT_A` to `VRAMCNT_I`: nine bytes on the ARM9's page. They are not consecutive:
        // `WRAMCNT` sits at `$04000247` between G and H, so H and I are one byte later.
        if (VRAMCNT..VRAMCNT + 10).contains(&offset) {
            if side == Side::Arm9 {
                let index = match offset - VRAMCNT {
                    0..=6 => offset - VRAMCNT,
                    7 => return false,
                    8 => 7,
                    _ => 8,
                };
                self.vram.write_cnt(index, value);
            }
            return true;
        }
        // The 3D engine's display registers: DISP3DCNT at `$04000060`, and the clear, fog, edge
        // and toon registers at `$04000330` to `$040003BF`.
        if side == Side::Arm9 {
            if (DISP3DCNT..DISP3DCNT + 2).contains(&offset) {
                let shift = 8 * (offset - DISP3DCNT) as u32;
                self.raster
                    .write_disp3dcnt(0xFF << shift, u16::from(value) << shift);
                return true;
            }
            if (THREE_D_START..THREE_D_END).contains(&offset) {
                self.write_3d_reg(offset, value);
                return true;
            }
        }
        let (engine, base) = match self.engine_for(side, offset) {
            Some(engine_base) => engine_base,
            None => return self.write_geometry(side, offset, value),
        };
        self.engine_write(engine, offset - base, value)
    }

    /// One byte of the 3D engine's display registers, `$04000330` to `$040003BF`.
    fn write_3d_reg(&mut self, reg: usize, value: u8) {
        let shift = 8 * (reg & 1) as u32;
        let value16 = u16::from(value) << shift;
        let mask16 = 0xFFu16 << shift;
        match reg & !1 {
            0x330..=0x33E => self
                .raster
                .write_edge_color((reg - 0x330) >> 1, mask16, value16),
            0x350..=0x352 => {
                // CLEAR_COLOR is four bytes wide.
                let shift = 8 * (reg - 0x350) as u32;
                self.raster
                    .write_clear_color(0xFF << shift, u32::from(value) << shift);
            }
            0x354 => self.raster.write_clear_depth(mask16, value16),
            0x358..=0x35A => {
                // FOG_COLOR is four bytes wide.
                let shift = 8 * (reg - 0x358) as u32;
                self.raster
                    .write_fog_color(0xFF << shift, u32::from(value) << shift);
            }
            0x35C => self.raster.write_fog_offset(mask16, value16),
            0x360..=0x37E => self.raster.write_fog_table(reg - 0x360, value),
            0x380..=0x3BE => self
                .raster
                .write_toon_table((reg - 0x380) >> 1, mask16, value16),
            _ => {}
        }
    }

    /// The geometry engine's ports, all 32-bit: the command FIFO, the direct command ports and
    /// `GXSTAT`. A word write arrives as four byte writes, so the bytes are gathered here and
    /// handed over on the last one.
    fn write_geometry(&mut self, side: Side, offset: usize, value: u8) -> bool {
        let port = if side != Side::Arm9 {
            None
        } else if (GXFIFO..GXFIFO_END).contains(&offset) {
            Some(0)
        } else if (COMMAND_START..COMMAND_END).contains(&offset) {
            Some(1)
        } else if (GXSTAT..GXSTAT_END).contains(&offset) {
            Some(2)
        } else {
            None
        };
        let Some(port) = port else {
            return false;
        };

        self.word[offset & 3] = value;
        if offset & 3 == 3 {
            let word = u32::from_le_bytes(self.word);
            match port {
                0 | 1 => {
                    let op = if port == 0 {
                        PendingGeometry::Fifo(word)
                    } else {
                        PendingGeometry::Direct(0x10 + ((offset - COMMAND_START) / 4) as u8, word)
                    };
                    let needed = match op {
                        PendingGeometry::Fifo(word) => self.three_d.fifo_word_entries(word),
                        PendingGeometry::Direct(..) => 1,
                    };
                    if self.pending_geometry.is_empty() && self.three_d.fifo_has_room(needed) {
                        match op {
                            PendingGeometry::Fifo(word) => self.three_d.write_fifo(word),
                            PendingGeometry::Direct(command, word) => {
                                self.three_d.write_direct(command, word)
                            }
                        }
                    } else {
                        self.pending_geometry.push_back(op);
                    }
                }
                _ => self.three_d.write_gx_stat(word),
            }
        }
        true
    }

    /// Which engine's page `offset` belongs to, and where that page starts. Engine A is the
    /// ARM9's `$04000000` page; the ARM7's `$04000000` page holds its own registers instead.
    fn engine_for(&self, side: Side, offset: usize) -> Option<(usize, usize)> {
        if side == Side::Arm9 && offset < 0x100 {
            Some((0, 0))
        } else if side == Side::Arm9 && (0x1000..0x1100).contains(&offset) {
            Some((1, 0x1000))
        } else {
            None
        }
    }

    /// The engine registers a game writes, one byte at a time.
    fn engine_write(&mut self, engine: usize, reg: usize, value: u8) -> bool {
        let two_d = &mut self.two_d[engine];

        // DISPCNT is the one four-byte register here.
        if reg < 4 {
            let shift = 8 * reg as u32;
            two_d.write_disp_cnt(0xFF << shift, u32::from(value) << shift);
            return true;
        }

        let shift = 8 * (reg & 1) as u32;
        let value16 = u16::from(value) << shift;
        let mask16 = 0xFFu16 << shift;
        match reg & !1 {
            0x08 => two_d.write_bg_cnt(0, mask16, value16),
            0x0A => two_d.write_bg_cnt(1, mask16, value16),
            0x0C => two_d.write_bg_cnt(2, mask16, value16),
            0x0E => two_d.write_bg_cnt(3, mask16, value16),
            0x10 => two_d.write_bg_h_ofs(0, mask16, value16),
            0x12 => two_d.write_bg_v_ofs(0, mask16, value16),
            0x14 => two_d.write_bg_h_ofs(1, mask16, value16),
            0x16 => two_d.write_bg_v_ofs(1, mask16, value16),
            0x18 => two_d.write_bg_h_ofs(2, mask16, value16),
            0x1A => two_d.write_bg_v_ofs(2, mask16, value16),
            0x1C => two_d.write_bg_h_ofs(3, mask16, value16),
            0x1E => two_d.write_bg_v_ofs(3, mask16, value16),
            0x20 => two_d.write_bg_pa(2, mask16, value16),
            0x22 => two_d.write_bg_pb(2, mask16, value16),
            0x24 => two_d.write_bg_pc(2, mask16, value16),
            0x26 => two_d.write_bg_pd(2, mask16, value16),
            0x28 | 0x2A => {
                let shift = 8 * (reg - 0x28) as u32;
                two_d.write_bg_x(2, 0xFF << shift, u32::from(value) << shift);
            }
            0x2C | 0x2E => {
                let shift = 8 * (reg - 0x2C) as u32;
                two_d.write_bg_y(2, 0xFF << shift, u32::from(value) << shift);
            }
            0x30 => two_d.write_bg_pa(3, mask16, value16),
            0x32 => two_d.write_bg_pb(3, mask16, value16),
            0x34 => two_d.write_bg_pc(3, mask16, value16),
            0x36 => two_d.write_bg_pd(3, mask16, value16),
            0x38 | 0x3A => {
                let shift = 8 * (reg - 0x38) as u32;
                two_d.write_bg_x(3, 0xFF << shift, u32::from(value) << shift);
            }
            0x3C | 0x3E => {
                let shift = 8 * (reg - 0x3C) as u32;
                two_d.write_bg_y(3, 0xFF << shift, u32::from(value) << shift);
            }
            0x40 => two_d.write_win_h(0, mask16, value16),
            0x42 => two_d.write_win_h(1, mask16, value16),
            0x44 => two_d.write_win_v(0, mask16, value16),
            0x46 => two_d.write_win_v(1, mask16, value16),
            0x48 => two_d.write_win_in(mask16, value16),
            0x4A => two_d.write_win_out(mask16, value16),
            0x4C => two_d.write_mosaic(mask16, value16),
            0x50 => two_d.write_bld_cnt(mask16, value16),
            0x52 => two_d.write_bld_alpha(mask16, value16),
            // BLDY is one byte; the second byte of the register is not part of it.
            0x54 => {
                if reg == 0x54 {
                    two_d.write_bld_y(u16::from(value));
                }
            }
            0x6C => two_d.write_master_bright(mask16, value16),
            _ => return false,
        }
        true
    }

    /// The GPU registers that are computed rather than stored.
    pub fn read_io8(&self, side: Side, offset: usize) -> Option<u8> {
        if offset == VCOUNT || offset == VCOUNT + 1 {
            return Some((self.vcount >> (8 * (offset - VCOUNT))) as u8);
        }
        if offset == DISPSTAT || offset == DISPSTAT + 1 {
            let stored = self.disp_stat[side.index()];
            let flags = self.disp_stat_flags(stored);
            return Some(((stored & !0x7 | flags) >> (8 * (offset - DISPSTAT))) as u8);
        }
        if side == Side::Arm9 {
            // The geometry engine's status and results, which change as commands run.
            if let Some(value) = self.three_d.read_byte(offset) {
                return Some(value);
            }
            // `DISP3DCNT` reads back what the renderer kept, its error bits already cleared.
            if (DISP3DCNT..DISP3DCNT + 2).contains(&offset) {
                return Some((self.raster.disp3d_cnt() >> (8 * (offset - DISP3DCNT))) as u8);
            }
        }
        // `VRAMSTAT`, which the ARM7 reads where the ARM9 writes `VRAMCNT_A`: bit 0 is bank C
        // serving the ARM7, bit 1 bank D.
        if side == Side::Arm7 && offset == VRAMCNT {
            return Some(self.vram.stat);
        }
        if side == Side::Arm9 {
            // The capture register's busy bit is hardware's to clear, so it is read from the
            // engine rather than from the page's copy.
            if (DISPACAP_START..DISPACAP_START + 4).contains(&offset) {
                return Some((self.disp_cap_cnt >> (8 * (offset - DISPACAP_START))) as u8);
            }
            if (POWCNT1..POWCNT1 + 2).contains(&offset) {
                return Some((self.pow_cnt1 >> (8 * (offset - POWCNT1))) as u8);
            }
            // Only the bits a bank has survive the write, and that is what reads back. `$04000247`
            // in this range is `WRAMCNT`, which the bus keeps.
            if (VRAMCNT..VRAMCNT + 10).contains(&offset) {
                let index = match offset - VRAMCNT {
                    0..=6 => offset - VRAMCNT,
                    7 => return None,
                    8 => 7,
                    _ => 8,
                };
                return Some(self.vram.cnt[index]);
            }
        }
        None
    }

    /// The GPU's state: the VRAM banks, the palettes and OAM, then the registers. The `VRAMCNT`
    /// bytes are not here: they live in the bus's I/O page and are replayed after a load.
    pub fn state(&self, out: &mut Vec<u8>) {
        self.vram.state(out);
        out.extend_from_slice(&self.palette);
        out.extend_from_slice(&self.oam);
        for stat in &self.disp_stat {
            out.extend_from_slice(&stat.to_le_bytes());
        }
        out.extend_from_slice(&self.vcount.to_le_bytes());
        out.extend_from_slice(&self.disp_cap_cnt.to_le_bytes());
        out.extend_from_slice(&self.pow_cnt1.to_le_bytes());
        out.push(u8::from(self.capturing));
        for engine in &self.two_d {
            engine.state(out);
        }
        self.three_d.state(out);
        self.raster.state(out);
        for pixel in &self.disp_fifo {
            out.extend_from_slice(&pixel.to_le_bytes());
        }
        out.push(self.disp_fifo_write);
        out.push(self.disp_fifo_read);
    }

    /// Reads back [`Gpu::state`] and hands back how many bytes it used.
    pub fn load_state(&mut self, bytes: &[u8]) -> Option<usize> {
        let mut at = 0;
        if !self.vram.load_state(&bytes[at..at + VRAM_LEN]) {
            return None;
        }
        at += VRAM_LEN;
        self.palette.copy_from_slice(&bytes[at..at + 0x800]);
        at += 0x800;
        self.oam.copy_from_slice(&bytes[at..at + 0x800]);
        at += 0x800;
        for stat in &mut self.disp_stat {
            *stat = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
            at += 2;
        }
        self.vcount = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
        at += 2;
        self.disp_cap_cnt = u32::from_le_bytes(bytes[at..at + 4].try_into().ok()?);
        at += 4;
        self.pow_cnt1 = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
        at += 2;
        self.capturing = bytes[at] != 0;
        at += 1;
        for engine in &mut self.two_d {
            at += engine.load_state(&bytes[at..]);
        }
        at = self.three_d.load_state(bytes, at)?;
        at += self.raster.load_state(&bytes[at..])?;
        // The polygon bounds are derived from the published polygon list; rebuild them so a
        // state loaded mid-frame carries on with the saved list's bounds.
        {
            let Gpu {
                raster, three_d, ..
            } = self;
            raster.compute_bounds(three_d.polygons(), three_d.vertices());
        }
        for pixel in &mut self.disp_fifo {
            *pixel = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
            at += 2;
        }
        let write = *bytes.get(at)?;
        let read = *bytes.get(at + 1)?;
        if write > 15 || read > 15 {
            return None;
        }
        self.disp_fifo_write = write;
        self.disp_fifo_read = read;
        at += 2;
        // The partial command word and any word held on a full FIFO are transient while the
        // machine is frozen, not part of the state layout: the FIFO's entries and `GXSTAT` are
        // restored above, so drop the previous machine's held bytes instead of committing them
        // into the loaded queue.
        self.word = [0; 4];
        self.pending_geometry.clear();
        Some(at)
    }

    /// How many bytes [`Gpu::state`] writes.
    pub const fn state_len() -> usize {
        VRAM_LEN
            + 2 * 0x800
            + 2 * 2
            + 2
            + 4
            + 2
            + 1
            + 2 * TwoD::state_len()
            + ThreeD::state_len()
            + Raster::state_len()
            + 16 * 2
            + 2
    }

    /// True while a command word is waiting for room in the geometry FIFO. GBATEK, *DS 3D
    /// Geometry Commands*: the STR is frozen and the bus held until data leaves the FIFO.
    #[inline]
    pub fn geometry_stalled(&self) -> bool {
        !self.pending_geometry.is_empty()
    }

    /// How many 40-bit FIFO entries a write at `offset` would add, or `None` when that page
    /// offset is not a FIFO or direct command port.
    pub fn geometry_entries(&self, offset: usize, value: u32) -> Option<u32> {
        if (GXFIFO..GXFIFO_END).contains(&offset) {
            Some(self.three_d.fifo_word_entries(value))
        } else if (COMMAND_START..COMMAND_END).contains(&offset) {
            Some(1)
        } else {
            None
        }
    }

    /// True when `entries` more 40-bit entries fit in the geometry FIFO.
    pub fn geometry_has_room(&self, entries: u32) -> bool {
        self.three_d.fifo_has_room(entries)
    }

    /// Commits waiting geometry words while the FIFO has room, in arrival order. Returns true
    /// while any word still waits.
    pub fn geometry_service(&mut self) -> bool {
        while let Some(&pending) = self.pending_geometry.front() {
            let needed = match pending {
                PendingGeometry::Fifo(word) => self.three_d.fifo_word_entries(word),
                PendingGeometry::Direct(..) => 1,
            };
            if !self.three_d.fifo_has_room(needed) {
                break;
            }
            self.pending_geometry.pop_front();
            match pending {
                PendingGeometry::Fifo(word) => self.three_d.write_fifo(word),
                PendingGeometry::Direct(command, word) => self.three_d.write_direct(command, word),
            }
        }
        !self.pending_geometry.is_empty()
    }

    /// Runs one queued geometry command at its documented cost; returns the ARM9 cycles spent, or
    /// zero while the engine is halted or waiting for parameters.
    pub fn geometry_run_timed(&mut self) -> u32 {
        self.three_d.run_timed().unwrap_or(0)
    }

    /// Recomputes `GXSTAT` and the engine's DMA/IRQ requests after a stalled step.
    pub fn geometry_refresh(&mut self) -> Request {
        self.three_d.refresh()
    }

    /// True when the machine should poll the geometry engine: a write, swap or state load may
    /// have given its per-instruction check something to act on, or a level condition is up.
    #[inline]
    pub fn geometry_needs_poll(&self) -> bool {
        self.three_d.needs_poll()
    }

    /// The machine polled the geometry engine: drop the dirty bit unless the check must still
    /// run next instruction.
    #[inline]
    pub fn geometry_polled(&mut self) {
        self.three_d.polled();
    }

    /// The geometry engine works through its command queue between instructions.
    pub fn pump_3d(&mut self) -> Request {
        self.three_d.pump()
    }

    /// True when the geometry engine has a batch ready: the machine's per-instruction test, so a
    /// frame that queued no geometry skips the pump call.
    #[inline]
    pub fn geometry_pending(&self) -> bool {
        self.three_d.pending()
    }

    /// True while `GXSTAT`'s IRQ condition holds. It is a level, not an event: the request stays
    /// asserted until the game changes `GXSTAT` or the queue state, across an `IF` acknowledge.
    #[inline]
    pub fn geometry_irq(&self) -> bool {
        self.three_d.irq()
    }

    /// True while the geometry FIFO is less than half full: the GXFIFO DMA channel's request.
    #[inline]
    pub fn gxfifo_half_full(&self) -> bool {
        self.three_d.half_full()
    }

    /// V-Blank: the geometry engine's finished frame becomes the one the rasterizer draws.
    pub fn swap_3d(&mut self) {
        self.three_d.swap_buffers();
        self.raster.invalidate();
    }

    /// The polygon list the 3D layer draws, and the vertices it indexes.
    pub fn polygons(&self) -> &[Polygon] {
        self.three_d.polygons()
    }

    pub fn polygon_vertices(&self) -> &[Vertex] {
        self.three_d.vertices()
    }

    /// The `VRAMCNT` bytes, which live in the I/O page rather than in the GPU, are replayed into
    /// the mapping after a state load. The slice is the ten bytes `$04000240` to `$04000249`;
    /// `$04000247` is `WRAMCNT` and belongs to the bus.
    pub fn sync_vram_cnt(&mut self, cnt: &[u8]) {
        for index in 0..9 {
            let at = if index < 7 { index } else { index + 1 };
            self.vram.write_cnt(index, cnt[at]);
        }
    }
}

/// Where `DISPCAPCNT` starts; kept apart from the engine register block because it belongs to
/// Engine A alone.
const DISPACAP_START: usize = DISPCAPCNT;

impl Default for Gpu {
    fn default() -> Self {
        Gpu::new()
    }
}

/// A packed 18-bit colour becomes the capture unit's, five bits a channel and bit 15 alpha.
/// A 3D pixel's alpha is its 6-bit alpha (bits 18-23) being non-zero, matching melonDS's
/// `a = ((val >> 24) != 0) ? 0x8000 : 0` in `SoftRenderer::DoCapture` (`src/GPU_Soft.cpp`,
/// GPU master 2026-12-19); a 2D pixel carries no 3D alpha field and captures as opaque.
fn rgb6_to_rgb5(color: u32) -> u16 {
    let r = (color & 0x3F) / 2;
    let g = ((color >> 6) & 0x3F) / 2;
    let b = ((color >> 12) & 0x3F) / 2;
    let alpha = color & IS_3D == 0 || (color >> 18) & 0x3F != 0;
    (u16::from(alpha) << 15) | ((b as u16) << 10) | ((g as u16) << 5) | r as u16
}

/// A little-endian read of `width` bytes, wrapping at the end so a mirrored region answers.
fn read_bytes(buffer: &[u8], index: usize, width: u32) -> u32 {
    let width = width as usize;
    let mut value = 0;
    for offset in 0..width {
        value |= u32::from(buffer[(index + offset) % buffer.len()]) << (8 * offset);
    }
    value
}

/// A little-endian write of `width` bytes, wrapping like [`read_bytes`].
fn put_bytes(buffer: &mut [u8], index: usize, width: u32, value: u32) {
    let width = width as usize;
    let len = buffer.len();
    for offset in 0..width {
        buffer[(index + offset) % len] = (value >> (8 * offset)) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::Gpu;

    /// A state saved mid-capture with a non-zero FIFO ring restores byte-identically, and
    /// out-of-range FIFO pointers are refused instead of panicking when used.
    #[test]
    fn a_gpu_state_round_trips_the_fifo_ring_and_refuses_bad_pointers() {
        let mut gpu = Gpu::new();
        for _ in 0..4 {
            gpu.write_disp_fifo(0x1234_5678);
        }
        gpu.sample_disp_fifo(0);
        gpu.disp_cap_cnt = (1 << 31) | (1 << 24);
        gpu.capturing = true;
        assert_eq!(gpu.disp_fifo_write, 8);
        assert_eq!(gpu.disp_fifo_read, 8);

        let mut state = Vec::new();
        gpu.state(&mut state);
        assert_eq!(state.len(), Gpu::state_len());

        let mut back = Gpu::new();
        assert_eq!(back.load_state(&state), Some(state.len()));
        assert!(back.capturing);
        assert_eq!(back.disp_fifo_write, 8);
        assert_eq!(back.disp_fifo_read, 8);
        let mut after = Vec::new();
        back.state(&mut after);
        assert_eq!(
            after, state,
            "mid-capture ring and pointers survive a round trip"
        );

        for offset in 0..2 {
            let mut malformed = state.clone();
            let last = malformed.len() - 2 + offset;
            malformed[last] = 16;
            let mut gpu = Gpu::new();
            assert_eq!(
                gpu.load_state(&malformed),
                None,
                "FIFO pointer {offset} = 16 is refused"
            );
        }
    }
}
