// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/gpu/.
//
// Upstream notice (src/core/gpu/gpu_3d_renderer.cpp at that commit):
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
//! The software rasterizer (`05-ds.md` §6.1, S7): the polygon list the geometry engine publishes
//! at V-Blank, turned into pixels — depth, textures, fog, edge marking, toon shading and alpha.
//!
//! The engine renders 256×192 at native resolution, one scanline at a time. Two layers are kept:
//! the front one, and a back one that only a front anti-aliased edge (DISP3DCNT bit 4) reads.
//! The pixels carry 18-bit colour, six bits a channel, plus bit 26, the mark the 2D engine reads
//! as "this is a 3D pixel, blend it the 3D way".
//!
//! What differs from NooDS, and why:
//! - No high-res (`resShift`) and no worker threads: v1 is native resolution on one thread.
//! - NooDS draws the 3D lines 48 ahead of the 2D engine and only while its `dirty3D` flag is set.
//!   Here a dirty frame is drawn one visible line at a time as the 2D engine reaches each line
//!   (GBATEK, *DS 3D Overview*: "Rendering is done scanline-by-scanline"; the rendering control
//!   registers "are not swapped", so each line reads the registers as they stand). A frame with
//!   nothing new keeps the last picture, which is the same cache rule. The lead is one line
//!   rather than 48 because the buffers hold the whole 192-line picture.
//! - The buffers are 256 pixels a line rather than NooDS's 512-entry lines that only fill half of
//!   each, so its `- 512` and `+ 512` neighbour reads become `- 256` and `+ 256`.
//! - `clear_depth` powers on at `0x7FFF`, most distant, as GBATEK and desmume have it; NooDS
//!   starts at 0, where the first depth test of a frame could never pass.
//! - NooDS keeps a `stencilClear` flag per scanline, because its 48-line cache can draw a line
//!   more than once as polygons arrive; a line here is drawn once, so one flag per line is enough.

use super::IS_3D;
use super::three_d::{POLYGONS, Polygon, Vertex};
use super::vram::Vram;

/// The 3D layer: native resolution, one pixel a dot.
pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 192;

/// One screen's worth of pixels, depth, polygon attributes and shadow stencil.
pub struct Raster {
    /// Front then back layer, 256×192.
    framebuffer: [Box<[u32]>; 2],
    /// The depth of each pixel: a 24-bit Z or a 16-bit W, as `w_buffer` decides.
    depth: [Box<[i32]>; 2],
    /// Per pixel: polygon ID 0-5, in bits 6-11 the ID of the translucent pixel over it, the
    /// translucent bit 12, fog 13, edge 14, and the edge alpha in bits 15-20.
    attrib: [Box<[u32]>; 2],
    /// The shadow-mask stencil: one bit a layer.
    stencil: Box<[u8]>,
    /// Whether the current line's stencil has been cleared for a mask group yet.
    stencil_clear: bool,
    /// The first and last-plus-one line each polygon covers.
    polygon_top: Box<[i16]>,
    polygon_bot: Box<[i16]>,
    /// The translucent polygons of the line being drawn, kept back until the solid ones are in.
    translucent: Box<[u16]>,
    /// `DISP3DCNT`: textures, shading, alpha, anti-aliasing, edge marking, fog.
    disp3d_cnt: u16,
    /// The eight `EDGE_COLOR` entries, one per group of eight polygon IDs.
    edge_color: [u16; 8],
    /// `CLEAR_COLOR`: the background colour, the clear-image flag and the clear polygon ID.
    clear_color: u32,
    /// `CLEAR_DEPTH`: the value every pixel starts at.
    clear_depth: u16,
    /// `FOG_COLOR`, `FOG_OFFSET` and the 32-entry density table.
    fog_color: u32,
    fog_offset: u16,
    fog_table: [u8; 32],
    /// The 32-entry toon and highlight ramp.
    toon_table: [u16; 32],
    /// Set when a register or the polygon list changed: the next frame must be drawn.
    dirty: bool,
    /// How many visible lines of the current frame are rasterized: 0 when the frame was skipped
    /// or has not begun, up to `HEIGHT` once every raw line is drawn.
    drawn: u8,
    /// The picture buffers are not serialized, so after a state load they hold whatever this
    /// machine drew before. Not part of the state: the next frame (or catch-up draw) refreshes.
    stale: bool,
}

impl Raster {
    pub fn new() -> Raster {
        let pixels = || vec![0u32; WIDTH * HEIGHT].into_boxed_slice();
        let depths = || vec![0i32; WIDTH * HEIGHT].into_boxed_slice();
        Raster {
            framebuffer: [pixels(), pixels()],
            depth: [depths(), depths()],
            attrib: [pixels(), pixels()],
            stencil: vec![0u8; WIDTH * HEIGHT].into_boxed_slice(),
            stencil_clear: false,
            polygon_top: vec![0i16; POLYGONS].into_boxed_slice(),
            polygon_bot: vec![0i16; POLYGONS].into_boxed_slice(),
            translucent: vec![0u16; POLYGONS].into_boxed_slice(),
            disp3d_cnt: 0,
            edge_color: [0; 8],
            clear_color: 0,
            // The power-on clear depth is 7FFFh, the most distant value (GBATEK, CLEAR_DEPTH:
            // "0..7FFFh, usually 7FFFh"); at 0 no polygon would pass its first depth test.
            clear_depth: 0x7FFF,
            fog_color: 0,
            fog_offset: 0,
            fog_table: [0; 32],
            toon_table: [0; 32],
            dirty: false,
            drawn: 0,
            stale: false,
        }
    }

    /// A 3D register or the polygon list changed: the next frame is drawn again.
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// Whether the picture buffers came from a loaded state and must be redrawn before use.
    pub fn stale(&self) -> bool {
        self.stale
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Whether a frame's drawing has begun and is not finished.
    pub fn drawing(&self) -> bool {
        self.drawn != 0
    }

    /// `DISP3DCNT` as it stands.
    pub fn disp3d_cnt(&self) -> u16 {
        self.disp3d_cnt
    }

    /// One line of the finished 3D picture, 256 pixels, or zeroes before the first frame.
    pub fn line(&self, line: usize) -> &[u32] {
        let at = line * WIDTH;
        &self.framebuffer[0][at..at + WIDTH]
    }

    /// Draws the whole picture through the per-line steps, from the polygon list the geometry
    /// engine published: the scanline bounds first, then each line in turn, finishing the one
    /// above it so edge marking and fog can read the finished pixels.
    pub fn draw_frame(&mut self, polygons: &[Polygon], vertices: &[Vertex], vram: &Vram) {
        self.start_frame(polygons, vertices);
        for line in 0..HEIGHT {
            self.render_line(line, polygons, vertices, vram);
        }
    }

    /// Starts a frame: recomputes the polygon bounds, clears the draw cursor and the dirty flag.
    pub fn start_frame(&mut self, polygons: &[Polygon], vertices: &[Vertex]) {
        self.compute_bounds(polygons, vertices);
        self.drawn = 0;
        self.dirty = false;
        self.stale = false;
    }

    /// Leaves the frame cached: nothing is rasterized until a later frame starts dirty with the
    /// 3D layer or raw-3D capture asking for it.
    pub fn skip_frame(&mut self) {
        self.drawn = 0;
    }

    /// The first and last-plus-one line each polygon covers.
    pub fn compute_bounds(&mut self, polygons: &[Polygon], vertices: &[Vertex]) {
        for (index, polygon) in polygons.iter().enumerate().take(self.polygon_top.len()) {
            // Start past the last line, so any vertex at all beats the sentinel.
            let mut top = (2 * HEIGHT) as i16;
            let mut bot = 0i16;
            let start = polygon.vertices as usize;
            let end = start + polygon.size as usize;
            if polygon.size >= 3 && end <= vertices.len() {
                for vertex in &vertices[start..end] {
                    if (vertex.y as i16) < top {
                        top = vertex.y as i16;
                    }
                    if (vertex.y as i16) > bot {
                        bot = vertex.y as i16;
                    }
                }
                // A horizontal line polygon would otherwise cover no scanline at all.
                if top == bot {
                    bot += 1;
                }
            } else {
                // Nothing to draw: a polygon with no vertex range never meets a line.
                top = 0;
                bot = 0;
            }
            self.polygon_top[index] = top;
            self.polygon_bot[index] = bot;
        }
    }

    /// One step of a frame's drawing, before the 2D engine reads `line`: draws the raw lines
    /// `line` needs — line 0 brings raw 0 and 1 because its finish reads the line below, each
    /// later line brings the raw line below it — and finishes `line`. NooDS's renderer does the
    /// same (`gpu_3d_renderer.cpp`: `drawScanline1(line); if (line > 0) finishScanline(line - 1);
    /// if (line == 191) finishScanline(191);`), one line at a time as the raster advances.
    pub fn render_line(
        &mut self,
        line: usize,
        polygons: &[Polygon],
        vertices: &[Vertex],
        vram: &Vram,
    ) {
        match line {
            0 if self.drawn == 0 => {
                self.draw_scanline(0, polygons, vertices, vram);
                if HEIGHT > 1 {
                    self.draw_scanline(1, polygons, vertices, vram);
                    self.drawn = 2;
                } else {
                    self.drawn = 1;
                }
                self.finish_scanline(0);
            }
            1..HEIGHT if usize::from(self.drawn) == line + 1 => {
                if line + 1 < HEIGHT {
                    self.draw_scanline(line + 1, polygons, vertices, vram);
                    self.drawn += 1;
                }
                self.finish_scanline(line);
            }
            _ => {}
        }
    }

    /// Clears one line and draws the polygons over it: the solid ones first, then the translucent
    /// ones, which blend over whatever is already there.
    fn draw_scanline(
        &mut self,
        line: usize,
        polygons: &[Polygon],
        vertices: &[Vertex],
        vram: &Vram,
    ) {
        // The clear colour is a 15-bit RGB with the clear-image flag in its bit 15, and the clear
        // polygon ID in its top byte.
        let color = IS_3D
            | rgba5_to_rgba6(
                ((self.clear_color & 0x001F_0000) >> 1) | (self.clear_color & 0x0000_7FFF),
            );
        let depth = if self.clear_depth == 0x7FFF {
            0xFFFFFF
        } else {
            i32::from(self.clear_depth) << 9
        };
        let clear_alpha = self.clear_color & 0x001F_0000;
        let attrib = ((self.clear_color & (1 << 15)) >> 2)
            | ((self.clear_color & 0x3F00_0000) >> 18)
            | ((self.clear_color & 0x3F00_0000) >> 24)
            | (0x3F << 15)
            | (u32::from(clear_alpha != 0 && (clear_alpha >> 16) < 31) << 12);

        let at = line * WIDTH;
        for x in 0..WIDTH {
            self.framebuffer[0][at + x] = color;
            self.depth[0][at + x] = depth;
            self.attrib[0][at + x] = attrib;
        }
        self.stencil_clear = false;

        let mut count = 0;
        for (index, polygon) in polygons.iter().enumerate().take(self.polygon_top.len()) {
            if (line as i16) < self.polygon_top[index] || (line as i16) >= self.polygon_bot[index] {
                continue;
            }
            // A3I5 and A5I3 carry their own alpha, so they are translucent whatever the polygon
            // attribute says.
            if polygon.alpha < 0x3F || polygon.texture_fmt == 1 || polygon.texture_fmt == 6 {
                self.translucent[count] = index as u16;
                count += 1;
            } else {
                self.draw_polygon(line, index, polygons, vertices, vram);
            }
        }
        for slot in 0..count {
            self.draw_polygon(
                line,
                self.translucent[slot] as usize,
                polygons,
                vertices,
                vram,
            );
        }
    }

    /// One polygon's slice of one line: the two edges, the interpolation along them and across,
    /// the depth and alpha tests, and the texel.
    #[allow(clippy::needless_range_loop)]
    fn draw_polygon(
        &mut self,
        line: usize,
        index: usize,
        polygons: &[Polygon],
        vertices: &[Vertex],
        vram: &Vram,
    ) {
        let polygon = &polygons[index];
        let size = polygon.size as usize;
        if !(3..=10).contains(&size) {
            return;
        }
        let start_at = polygon.vertices as usize;
        if start_at + size > vertices.len() {
            return;
        }
        let mut verts = [Vertex::default(); 10];
        verts[..size].copy_from_slice(&vertices[start_at..start_at + size]);

        // An unclipped quad-as-strip has its last two vertices the other way round.
        if polygon.crossed {
            verts.swap(2, 3);
        }

        // Find the starting (top) vertex.
        let mut start = 0;
        for i in 0..size {
            if verts[start].y > verts[i].y {
                start = i;
            }
        }

        // Set the starting edges, then follow them forwards and backwards to the line.
        let mut v = [start, (start + 1) % size, start, (start + size - 1) % size];
        let line_i = line as i32;
        while verts[v[1]].y <= line_i {
            v[0] = v[1];
            v[1] = (v[1] + 1) % size;
            if v[0] == start {
                break; // Full loop, no intersection
            }
        }
        while verts[v[3]].y <= line_i {
            v[2] = v[3];
            v[3] = (v[3] + size - 1) % size;
            if v[2] == start {
                break; // Full loop, no intersection
            }
        }

        // The winding decides which edge is the left one.
        if polygon.clockwise {
            v.swap(0, 2);
            v.swap(1, 3);
        }
        if verts[v[0]].y > verts[v[1]].y {
            v.swap(0, 1);
        }
        if verts[v[2]].y > verts[v[3]].y {
            v.swap(2, 3);
        }

        let line_u = line as u32;
        let aa = self.disp3d_cnt & (1 << 4) != 0;
        let mut x1: u32;
        let mut x2: u32;
        let mut x3: u32;
        let mut x4: u32;
        let (mut x1a, mut x2a, mut x3a, mut x4a) = (0x3Fu32, 0x3Fu32, 0x3Fu32, 0x3Fu32);

        // The left edge's bounds.
        if verts[v[0]].y == verts[v[1]].y {
            // Horizontal.
            x1 = verts[v[0]].x as u32;
            x2 = verts[v[1]].x as u32;
            if verts[v[0]].x > verts[v[1]].x {
                v.swap(0, 1);
                std::mem::swap(&mut x1, &mut x2);
            }
        } else if (verts[v[1]].x - verts[v[0]].x).unsigned_abs()
            > (verts[v[1]].y - verts[v[0]].y) as u32
        {
            // X-major: interpolate with an extra bit of precision so the result can be rounded.
            let (x0, x1_, y0, y1_) = edge_x_y(&verts, &v, 0);
            x1 = interpolate_linear(x0 << 1, x1_ << 1, y0, line_u, y1_) + 1;
            x2 = interpolate_linear(x0 << 1, x1_ << 1, y0, line_u + 1, y1_) + 1;
            let negative = verts[v[0]].x > verts[v[1]].x;
            if negative {
                v.swap(0, 1);
                std::mem::swap(&mut x1, &mut x2);
            }
            if aa {
                let (x0, x1_, y0, y1_) = edge_x_y(&verts, &v, 0);
                x1a = interpolate_linear(y0 << 6, y1_ << 6, x0 << 1, x1, x1_ << 1) & 0x3F;
                x2a = interpolate_linear(y0 << 6, y1_ << 6, x0 << 1, x2.wrapping_sub(2), x1_ << 1)
                    & 0x3F;
                if negative {
                    x1a = 0x3F - x1a;
                    x2a = 0x3F - x2a;
                }
            }
            x1 >>= 1;
            x2 >>= 1;
        } else {
            // Y-major: negative edges are interpolated in reverse from positive ones.
            let (x0, x1_, y0, y1_) = edge_x_y(&verts, &v, 0);
            x1 = if x0 > x1_ {
                interpolate_lin_rev(x0 << 6, x1_ << 6, y0, line_u, y1_).wrapping_sub(1)
            } else {
                interpolate_linear(x0 << 6, x1_ << 6, y0, line_u, y1_)
            };
            if aa {
                if x0.abs_diff(x1_) == y1_ - y0 {
                    x1a = 0x20;
                    x2a = 0x20;
                } else {
                    x1a = 0x3F - (x1 & 0x3F);
                    x2a = x1a;
                }
            }
            x2 = x1 >> 6;
            x1 = x2;
        }

        // The right edge's bounds.
        if verts[v[2]].y == verts[v[3]].y {
            // Horizontal.
            x3 = verts[v[2]].x as u32;
            x4 = verts[v[3]].x as u32;
            if verts[v[2]].x > verts[v[3]].x {
                v.swap(2, 3);
                std::mem::swap(&mut x3, &mut x4);
            }
        } else if verts[v[2]].x == verts[v[3]].x {
            // A vertical right edge has its X reduced by one, unless the polygon is a line.
            x3 = verts[v[2]].x as u32;
            if (verts[v[0]].x != verts[v[1]].x || verts[v[0]].x != verts[v[2]].x) && x3 > 0 {
                x3 -= 1;
            }
            x4 = x3;
        } else if (verts[v[3]].x - verts[v[2]].x).unsigned_abs()
            > (verts[v[3]].y - verts[v[2]].y) as u32
        {
            // X-major.
            let (x2_, x3_, y2, y3) = edge_x_y(&verts, &v, 2);
            x3 = interpolate_linear(x2_ << 1, x3_ << 1, y2, line_u, y3) + 1;
            x4 = interpolate_linear(x2_ << 1, x3_ << 1, y2, line_u + 1, y3) + 1;
            let negative = verts[v[2]].x > verts[v[3]].x;
            if negative {
                v.swap(2, 3);
                std::mem::swap(&mut x3, &mut x4);
            }
            if aa {
                let (x2_, x3_, y2, y3) = edge_x_y(&verts, &v, 2);
                x3a = interpolate_linear(y2 << 6, y3 << 6, x2_ << 1, x3, x3_ << 1) & 0x3F;
                x4a = interpolate_linear(y2 << 6, y3 << 6, x2_ << 1, x4.wrapping_sub(2), x3_ << 1)
                    & 0x3F;
                if !negative {
                    x3a = 0x3F - x3a;
                    x4a = 0x3F - x4a;
                }
            }
            x3 >>= 1;
            x4 >>= 1;
        } else {
            // Y-major.
            let (x2_, x3_, y2, y3) = edge_x_y(&verts, &v, 2);
            x3 = if x2_ > x3_ {
                interpolate_lin_rev(x2_ << 6, x3_ << 6, y2, line_u, y3).wrapping_sub(1)
            } else {
                interpolate_linear(x2_ << 6, x3_ << 6, y2, line_u, y3)
            };
            if aa {
                if x2_.abs_diff(x3_) == y3 - y2 {
                    x3a = 0x20;
                    x4a = 0x20;
                } else {
                    x3a = x3 & 0x3F;
                    x4a = x3a;
                }
            }
            x4 = x3 >> 6;
            x3 = x4;
        }

        // Reduce the bounds so they don't overlap, and handle crossed edges: those become
        // "dotted" where their orientation is wrong.
        if x2 > x1 {
            x2 -= 1;
        }
        if x4 > x3 {
            x4 -= 1;
        }
        if x2 > x3 {
            x2 = x3;
        }
        if x1 > x2 {
            x2 = x1;
            x1a = 0x3F - x1a;
            x2a = 0x3F - x2a;
        }
        if x2 > x3 {
            x3 = x2;
        }
        if x3 > x4 {
            x3 = x4;
            x3a = 0x3F - x3a;
            x4a = 0x3F - x4a;
        }

        // The leftmost edge comes first.
        if x1 > x4 {
            v.swap(0, 2);
            v.swap(1, 3);
            std::mem::swap(&mut x1, &mut x3);
            std::mem::swap(&mut x2, &mut x4);
            std::mem::swap(&mut x1a, &mut x3a);
            std::mem::swap(&mut x2a, &mut x4a);
        }

        // Interpolate along whichever axis is more precise on each edge.
        let mut xe1 = [0u32; 2];
        let mut xe = [0u32; 2];
        let mut xe2 = [0u32; 2];
        let hide_left = if (verts[v[1]].x - verts[v[0]].x).unsigned_abs()
            > (verts[v[1]].y - verts[v[0]].y).unsigned_abs()
        {
            xe1[0] = verts[v[0]].x as u32;
            xe[0] = x1;
            xe2[0] = verts[v[1]].x as u32;
            verts[v[0]].y < verts[v[1]].y
        } else {
            xe1[0] = verts[v[0]].y as u32;
            xe[0] = line_u;
            xe2[0] = verts[v[1]].y as u32;
            false
        };
        let hide_right = if (verts[v[3]].x - verts[v[2]].x).unsigned_abs()
            > (verts[v[3]].y - verts[v[2]].y).unsigned_abs()
        {
            xe1[1] = verts[v[2]].x as u32;
            xe[1] = x4;
            xe2[1] = verts[v[3]].x as u32;
            verts[v[2]].y > verts[v[3]].y
        } else {
            xe1[1] = verts[v[2]].y as u32;
            xe[1] = line_u;
            xe2[1] = verts[v[3]].y as u32;
            verts[v[2]].x != verts[v[3]].x
        };

        // Apply the W-shift that reduces (or expands) W values to 16 bits.
        let mut ws = [0u32; 4];
        for (slot, entry) in ws.iter_mut().enumerate() {
            let w = verts[v[slot]].w as u32;
            *entry = if polygon.w_shift >= 0 {
                w >> (polygon.w_shift.min(31) as u32)
            } else {
                w << ((-i32::from(polygon.w_shift)).min(31) as u32)
            };
        }

        // Interpolate the depth, the W value, the vertex colour and the texture coordinates along
        // both edges for this line.
        let mut ze = [0u32; 2];
        let mut we = [0u32; 2];
        let (mut re, mut ge, mut be) = ([0u32; 2], [0u32; 2], [0u32; 2]);
        let (mut se, mut te) = ([0u32; 2], [0u32; 2]);
        for i in 0..2 {
            let i2 = i * 2;
            let (a, b) = (verts[v[i2]], verts[v[i2 + 1]]);
            ze[i] = interpolate_linear(a.z as u32, b.z as u32, xe1[i], xe[i], xe2[i]);

            // Fall back to linear interpolation when the W values are equal and their lower bits
            // are clear: perspective is not at stake then.
            if ws[i2] == ws[i2 + 1] && ws[i2] & 0x00FE == 0 {
                we[i] = interpolate_linear(ws[i2], ws[i2 + 1], xe1[i], xe[i], xe2[i]);
                // Colours get three extra bits during interpolation.
                re[i] = interpolate_linear(
                    (a.color & 0x3F) << 3,
                    (b.color & 0x3F) << 3,
                    xe1[i],
                    xe[i],
                    xe2[i],
                );
                ge[i] = interpolate_linear(
                    ((a.color >> 6) & 0x3F) << 3,
                    ((b.color >> 6) & 0x3F) << 3,
                    xe1[i],
                    xe[i],
                    xe2[i],
                );
                be[i] = interpolate_linear(
                    ((a.color >> 12) & 0x3F) << 3,
                    ((b.color >> 12) & 0x3F) << 3,
                    xe1[i],
                    xe[i],
                    xe2[i],
                );
                // Texture coordinates are signed, so interpolate them offset into unsigned.
                se[i] = interpolate_linear(
                    (a.s as i32 + 0xFFFF) as u32,
                    (b.s as i32 + 0xFFFF) as u32,
                    xe1[i],
                    xe[i],
                    xe2[i],
                )
                .wrapping_sub(0xFFFF);
                te[i] = interpolate_linear(
                    (a.t as i32 + 0xFFFF) as u32,
                    (b.t as i32 + 0xFFFF) as u32,
                    xe1[i],
                    xe[i],
                    xe2[i],
                )
                .wrapping_sub(0xFFFF);
            } else {
                // A perspective factor with nine bits of precision, from the two W values.
                let factor = if xe[i] <= xe1[i] {
                    0
                } else if xe[i] >= xe2[i] {
                    1 << 9
                } else {
                    let wa = (ws[i2] >> 1) + u32::from(ws[i2] & 1 != 0 && ws[i2 + 1] & 1 == 0);
                    let numerator = u64::from((ws[i2] >> 1).wrapping_mul(xe[i] - xe1[i])) << 9;
                    let denominator = u64::from((ws[i2 + 1] >> 1).wrapping_mul(xe2[i] - xe[i]))
                        + u64::from(wa.wrapping_mul(xe[i] - xe1[i]));
                    numerator.checked_div(denominator).unwrap_or(0) as u32
                };

                we[i] = interpolate_factor(factor, 9, ws[i2], ws[i2 + 1]);
                re[i] = interpolate_factor(factor, 9, (a.color & 0x3F) << 3, (b.color & 0x3F) << 3);
                ge[i] = interpolate_factor(
                    factor,
                    9,
                    ((a.color >> 6) & 0x3F) << 3,
                    ((b.color >> 6) & 0x3F) << 3,
                );
                be[i] = interpolate_factor(
                    factor,
                    9,
                    ((a.color >> 12) & 0x3F) << 3,
                    ((b.color >> 12) & 0x3F) << 3,
                );
                se[i] = interpolate_factor(
                    factor,
                    9,
                    (a.s as i32 + 0xFFFF) as u32,
                    (b.s as i32 + 0xFFFF) as u32,
                )
                .wrapping_sub(0xFFFF);
                te[i] = interpolate_factor(
                    factor,
                    9,
                    (a.t as i32 + 0xFFFF) as u32,
                    (b.t as i32 + 0xFFFF) as u32,
                )
                .wrapping_sub(0xFFFF);
            }
        }

        // A shadow mask polygon starts a group: clear the stencil so its failing pixels show.
        if polygon.mode == 3 && polygon.id == 0 {
            if !self.stencil_clear {
                let at = line * WIDTH;
                self.stencil[at..at + WIDTH].fill(0);
                self.stencil_clear = true;
            }
        } else {
            self.stencil_clear = false;
        }

        // The right bound is incremented for drawing and for interpolation across the line.
        let mut x1e = x1;
        x4 = x4.wrapping_add(1);
        let mut x4e = x4;

        // Opaque pixels with no edge effects hide some edges.
        if polygon.alpha != 0 && self.disp3d_cnt & ((1 << 4) | (1 << 5)) == 0 {
            if hide_left {
                x1e = x2 + 1;
            }
            if hide_right {
                x4e = x3;
            }
            if !(hide_left && hide_right) && x4e <= x1e {
                x4e = x1e + 1;
            }
        }

        // Edge traversal skips horizontal edges, so the top and bottom spans count as edges.
        let horizontal =
            line as i16 == self.polygon_top[index] || line as i16 == self.polygon_bot[index] - 1;

        let mut last_s = 0xFFFFi32;
        let mut last_t = 0xFFFFi32;
        let mut texel = 0u32;
        let mut x = x1;
        while x < x4 {
            // Walk the gaps between edges on a wireframe polygon instead of each pixel.
            if !horizontal && polygon.alpha == 0 && x == x2 + 1 && x3 > x2 {
                x = x3;
            }
            if x >= WIDTH as u32 {
                break;
            }

            let mut layer = 0;
            let i = line * WIDTH + x as usize;

            // The interpolation factor across the line: only needed when the edges disagree.
            let factor: i64 = if we[0] == we[1] && we[0] & 0x7F == 0 {
                -1
            } else if x <= x1 {
                0
            } else if x >= x4 {
                1 << 8
            } else {
                let numerator = we[0].wrapping_mul(x - x1) << 8;
                let denominator = we[1]
                    .wrapping_mul(x4 - x)
                    .wrapping_add(we[0].wrapping_mul(x - x1));
                numerator.checked_div(denominator).unwrap_or(0) as i64
            };

            // Work out the pixel's depth, from W when the polygon wants a W-buffer.
            let depth = if polygon.w_buffer {
                let shifted = if factor < 0 {
                    interpolate_linear(we[0], we[1], x1, x, x4)
                } else {
                    interpolate_factor(factor as u32, 8, we[0], we[1])
                } as i32;
                if polygon.w_shift > 0 {
                    shifted << polygon.w_shift.min(31)
                } else {
                    shifted >> (-i32::from(polygon.w_shift)).min(31)
                }
            } else {
                interpolate_linear(ze[0], ze[1], x1, x, x4) as i32
            };

            // Check the depth against the buffer, which a depth-equal polygon tests instead of
            // beating. The back layer only matters under an anti-aliased front edge.
            let mut depth_pass = [false; 2];
            if polygon.depth_test_equal {
                let margin = if polygon.w_buffer { 0xFF } else { 0x200 };
                depth_pass[0] =
                    self.depth[0][i] >= depth - margin && self.depth[0][i] <= depth + margin;
                depth_pass[1] = aa
                    && self.attrib[0][i] & (1 << 14) != 0
                    && self.depth[1][i] >= depth - margin
                    && self.depth[1][i] <= depth + margin;
            } else {
                depth_pass[0] = self.depth[0][i] > depth;
                depth_pass[1] =
                    aa && self.attrib[0][i] & (1 << 14) != 0 && self.depth[1][i] > depth;
            }

            // Check if the pixel should be drawn.
            if polygon.mode == 3 {
                if polygon.id == 0 {
                    // A shadow mask draws no pixels, but marks the ones that fail the depth test.
                    if !depth_pass[0] {
                        self.stencil[i] |= 1;
                    }
                    if !depth_pass[1] {
                        self.stencil[i] |= 1 << 1;
                    }
                    x += 1;
                    continue;
                }
                if !depth_pass[0]
                    || self.stencil[i] & 1 == 0
                    || self.attrib[0][i] & 0x3F == u32::from(polygon.id)
                {
                    // A shadow pixel only draws where the stencil is set and the pixel under it
                    // belongs to another polygon.
                    if !depth_pass[1]
                        || self.stencil[i] & (1 << 1) == 0
                        || self.attrib[1][i] & 0x3F == u32::from(polygon.id)
                    {
                        x += 1;
                        continue;
                    }
                    layer = 1;
                }
            } else if !depth_pass[0] {
                // A normal pixel only draws if one of the two layers passes.
                if !depth_pass[1] {
                    x += 1;
                    continue;
                }
                layer = 1;
            }

            // Interpolate the vertex colour across the line; three extra bits then dropped.
            let (rv, gv, bv) = if factor < 0 {
                (
                    interpolate_linear(re[0], re[1], x1, x, x4) >> 3,
                    interpolate_linear(ge[0], ge[1], x1, x, x4) >> 3,
                    interpolate_linear(be[0], be[1], x1, x, x4) >> 3,
                )
            } else {
                (
                    interpolate_factor(factor as u32, 8, re[0], re[1]) >> 3,
                    interpolate_factor(factor as u32, 8, ge[0], ge[1]) >> 3,
                    interpolate_factor(factor as u32, 8, be[0], be[1]) >> 3,
                )
            };
            let mut color = (u32::from(if polygon.alpha != 0 {
                polygon.alpha
            } else {
                0x3F
            }) << 18)
                | (bv << 12)
                | (gv << 6)
                | rv;

            // Blend the texture with the vertex colour.
            if polygon.texture_fmt != 0 {
                let (s, t) = if factor < 0 {
                    (
                        ((interpolate_linear(
                            se[0].wrapping_add(0xFFFF),
                            se[1].wrapping_add(0xFFFF),
                            x1,
                            x,
                            x4,
                        )
                        .wrapping_sub(0xFFFF)) as i32)
                            >> 4,
                        ((interpolate_linear(
                            te[0].wrapping_add(0xFFFF),
                            te[1].wrapping_add(0xFFFF),
                            x1,
                            x,
                            x4,
                        )
                        .wrapping_sub(0xFFFF)) as i32)
                            >> 4,
                    )
                } else {
                    (
                        ((interpolate_factor(
                            factor as u32,
                            8,
                            se[0].wrapping_add(0xFFFF),
                            se[1].wrapping_add(0xFFFF),
                        )
                        .wrapping_sub(0xFFFF)) as i32)
                            >> 4,
                        ((interpolate_factor(
                            factor as u32,
                            8,
                            te[0].wrapping_add(0xFFFF),
                            te[1].wrapping_add(0xFFFF),
                        )
                        .wrapping_sub(0xFFFF)) as i32)
                            >> 4,
                    )
                };

                // Only sample a new texel when the coordinates changed.
                if s != last_s || t != last_t {
                    last_s = s;
                    last_t = t;
                    texel = self.read_texture(polygon, s, t, vram);
                }

                color = blend_texel(
                    texel,
                    color,
                    polygon.mode,
                    &self.toon_table,
                    self.disp3d_cnt,
                );
            } else if polygon.mode == 2 {
                color = shade_toon(color, &self.toon_table, self.disp3d_cnt);
            }

            // Skip completely transparent pixels, and hidden edge pixels of an opaque pixel.
            if color & 0xFC_0000 == 0
                || ((x < x1e || x >= x4e)
                    && (color >> 18 == 0x3F || self.disp3d_cnt & (1 << 3) == 0))
            {
                x += 1;
                continue;
            }

            // Draw the pixel, marked with an extra bit as the 3D pixel the 2D engine blends.
            if color >> 18 == 0x3F {
                let mut edge_alpha = 0x3F;
                let edge = x <= x2 || x >= x3 || horizontal;

                // Push the previous pixel to the back layer when drawing a front antialiased edge.
                if aa && layer == 0 && edge {
                    self.framebuffer[1][i] = self.framebuffer[0][i];
                    self.depth[1][i] = self.depth[0][i];
                    self.attrib[1][i] = self.attrib[0][i];
                    if x <= x2 {
                        edge_alpha = interpolate_linear(x1a, x2a, x1, x, x2);
                    } else if x >= x3 {
                        edge_alpha = interpolate_linear(x3a, x4a, x3, x, x4);
                    }
                }

                self.framebuffer[layer][i] = IS_3D | color;
                self.depth[layer][i] = depth;
                self.attrib[layer][i] = (self.attrib[layer][i] & 0x0FC0)
                    | (edge_alpha << 15)
                    | (u32::from(edge) << 14)
                    | (u32::from(polygon.fog) << 13)
                    | u32::from(polygon.id);
            } else if self.attrib[layer][i] & (1 << 12) == 0
                || (self.attrib[layer][i] >> 6) & 0x3F != u32::from(polygon.id)
            {
                // A translucent pixel draws only over an opaque one or one of another polygon.
                let base = self.framebuffer[layer][i];
                let blended = if self.disp3d_cnt & (1 << 3) != 0 && base & 0xFC_0000 != 0 {
                    interpolate_color(base, color, 0, color >> 18, 63)
                } else {
                    color
                };
                self.framebuffer[layer][i] = IS_3D | blended;
                if polygon.trans_new_depth {
                    self.depth[layer][i] = depth;
                }
                self.attrib[layer][i] = (self.attrib[layer][i]
                    & (0x1FC03F | (u32::from(polygon.fog) << 13)))
                    | (1 << 12)
                    | (u32::from(polygon.id) << 6);

                // Blend with the back layer too when drawing over a front antialiased edge.
                if aa && layer == 0 && self.attrib[0][i] & (1 << 14) != 0 {
                    let back = self.framebuffer[1][i];
                    self.framebuffer[1][i] = IS_3D
                        | if self.disp3d_cnt & (1 << 3) != 0 && back & 0xFC_0000 != 0 {
                            interpolate_color(back, color, 0, color >> 18, 63)
                        } else {
                            color
                        };
                    if polygon.trans_new_depth {
                        self.depth[1][i] = depth;
                    }
                    self.attrib[1][i] = (self.attrib[1][i]
                        & (0x1FC03F | (u32::from(polygon.fog) << 13)))
                        | (1 << 12)
                        | (u32::from(polygon.id) << 6);
                }
            }

            x += 1;
        }
    }

    /// The finish pass for one line: edge marking, then fog, then anti-aliasing.
    fn finish_scanline(&mut self, line: usize) {
        let clear_depth = if self.clear_depth == 0x7FFF {
            0xFFFFFF
        } else {
            i32::from(self.clear_depth) << 9
        };

        // Edge marking: a pixel draws its edge colour where a neighbour belongs to another polygon
        // and is further away.
        if self.disp3d_cnt & (1 << 5) != 0 {
            let at = line * WIDTH;
            for x in 0..WIDTH {
                let i = at + x;
                if self.attrib[0][i] & (1 << 14) == 0 {
                    continue;
                }
                let ids = [
                    if x > 0 {
                        self.attrib[0][i - 1] & 0x3F
                    } else {
                        self.clear_color >> 24
                    },
                    if x < WIDTH - 1 {
                        self.attrib[0][i + 1] & 0x3F
                    } else {
                        self.clear_color >> 24
                    },
                    if line > 0 {
                        self.attrib[0][i - WIDTH] & 0x3F
                    } else {
                        self.clear_color >> 24
                    },
                    if line < HEIGHT - 1 {
                        self.attrib[0][i + WIDTH] & 0x3F
                    } else {
                        self.clear_color >> 24
                    },
                ];
                let depths = [
                    if x > 0 {
                        self.depth[0][i - 1]
                    } else {
                        clear_depth
                    },
                    if x < WIDTH - 1 {
                        self.depth[0][i + 1]
                    } else {
                        clear_depth
                    },
                    if line > 0 {
                        self.depth[0][i - WIDTH]
                    } else {
                        clear_depth
                    },
                    if line < HEIGHT - 1 {
                        self.depth[0][i + WIDTH]
                    } else {
                        clear_depth
                    },
                ];
                let id = self.attrib[0][i] & 0x3F;
                for slot in 0..4 {
                    if id != ids[slot] && self.depth[0][i] < depths[slot] {
                        self.framebuffer[0][i] = IS_3D
                            | rgba5_to_rgba6(
                                (0x1F << 15) | u32::from(self.edge_color[(id >> 3) as usize]),
                            );
                        self.attrib[0][i] = (self.attrib[0][i] & !(0x3F << 15)) | (0x20 << 15);
                        break;
                    }
                }
            }
        }

        // Fog: scale each pixel towards the fog colour by the density its depth gives.
        if self.disp3d_cnt & (1 << 7) != 0 {
            let fog = rgba5_to_rgba6(
                ((self.fog_color & 0x001F_0000) >> 1) | (self.fog_color & 0x0000_7FFF),
            );
            let fog_step = 0x400 >> ((self.disp3d_cnt & 0x0F00) >> 8);
            let layers = if self.disp3d_cnt & (1 << 4) != 0 {
                2
            } else {
                1
            };
            for layer in 0..layers {
                for x in 0..WIDTH {
                    let i = line * WIDTH + x;
                    if self.attrib[layer][i] & (1 << 13) == 0 {
                        continue;
                    }
                    // The fog table index this pixel's depth lands on.
                    let offset = self.depth[layer][i] / 0x200 - i32::from(self.fog_offset);
                    let n = if fog_step > 0 {
                        offset / fog_step - 1
                    } else if offset > 0 {
                        31
                    } else {
                        0
                    };
                    let density = if n >= 31 {
                        self.fog_table[31]
                    } else if n < 0 || fog_step == 0 {
                        self.fog_table[0]
                    } else {
                        let m = offset % fog_step;
                        if m >= 0 {
                            ((u32::from(self.fog_table[n as usize + 1]) * m as u32
                                + u32::from(self.fog_table[n as usize])
                                    * (fog_step as u32 - m as u32))
                                / fog_step as u32) as u8
                        } else {
                            self.fog_table[0]
                        }
                    };
                    // 127 is nudged up so it is opaque rather than a divide by 128 that loses it.
                    let density = if density == 127 { density + 1 } else { density };
                    let base = self.framebuffer[layer][i];
                    let blend = |shift: u32| {
                        (((fog >> shift) & 0x3F) * u32::from(density)
                            + ((base >> shift) & 0x3F) * (128 - u32::from(density)))
                            / 128
                    };
                    if self.disp3d_cnt & (1 << 6) != 0 {
                        // Alpha-only fog leaves the colour alone.
                        self.framebuffer[layer][i] = (base & !(0x3F << 18)) | (blend(18) << 18);
                    } else {
                        self.framebuffer[layer][i] = IS_3D
                            | (blend(18) << 18)
                            | (blend(12) << 12)
                            | (blend(6) << 6)
                            | blend(0);
                    }
                }
            }
        }

        // Anti-aliasing: blend the front layer's edge pixels with the back layer.
        if self.disp3d_cnt & (1 << 4) != 0 {
            for x in 0..WIDTH {
                let i = line * WIDTH + x;
                if (self.attrib[0][i] >> 15) & 0x3F >= 0x3F {
                    continue;
                }
                let front = self.framebuffer[0][i];
                let back = self.framebuffer[1][i];
                if (back >> 18) & 0x3F != 0 {
                    self.framebuffer[0][i] = IS_3D
                        | interpolate_color(back, front, 0, (self.attrib[0][i] >> 15) & 0x3F, 0x3F);
                } else {
                    self.framebuffer[0][i] =
                        (front & !0xFC_0000) | ((self.attrib[0][i] & 0x1F_8000) << 3);
                }
            }
        }
    }

    /// Reads one texel of a polygon's texture at (s, t), in 18-bit colour: six bits a channel.
    fn read_texture(&self, polygon: &Polygon, mut s: i32, mut t: i32, vram: &Vram) -> u32 {
        let size_s = i32::from(polygon.size_s);
        let size_t = i32::from(polygon.size_t);

        // Handle S-coordinate overflows.
        if polygon.repeat_s {
            // Flip the S-coordinate every second repeat.
            if polygon.flip_s && s & size_s != 0 {
                s = -1 - s;
            }
            s &= size_s - 1;
        } else if s < 0 {
            s = 0;
        } else if s >= size_s {
            s = size_s - 1;
        }

        // Handle T-coordinate overflows.
        if polygon.repeat_t {
            if polygon.flip_t && t & size_t != 0 {
                t = -1 - t;
            }
            t &= size_t - 1;
        } else if t < 0 {
            t = 0;
        } else if t >= size_t {
            t = size_t - 1;
        }

        let address = polygon.texture_addr + (t * size_s + s) as u32;
        let palette_addr = polygon.palette_addr;
        let palette = |index: u32| self.palette_word(vram, palette_addr + index * 2);

        match polygon.texture_fmt {
            // No texture: the vertex colour alone.
            0 => 0,
            // A3I5: three bits of alpha, five of palette index.
            1 => match self.texel(vram, address) {
                Some(byte) => {
                    let index = u32::from(byte & 0x1F);
                    let alpha = u32::from(byte >> 5);
                    let alpha = alpha * 4 + alpha / 2;
                    let color = palette(index).unwrap_or(0) & !0x8000;
                    rgba5_to_rgba6((alpha << 15) | u32::from(color))
                }
                None => 0,
            },
            // 4-colour palette: two bits a texel, four to a byte.
            2 => match self.texel(vram, polygon.texture_addr + (t * size_s + s) as u32 / 4) {
                Some(byte) => {
                    let index = u32::from((byte >> ((s % 4) * 2)) & 0x03);
                    if polygon.transparent0 && index == 0 {
                        return 0;
                    }
                    match palette(index) {
                        Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                        None => 0,
                    }
                }
                None => 0,
            },
            // 16-colour palette: four bits a texel, two to a byte.
            3 => match self.texel(vram, polygon.texture_addr + (t * size_s + s) as u32 / 2) {
                Some(byte) => {
                    let index = u32::from((byte >> ((s % 2) * 4)) & 0x0F);
                    if polygon.transparent0 && index == 0 {
                        return 0;
                    }
                    match palette(index) {
                        Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                        None => 0,
                    }
                }
                None => 0,
            },
            // 256-colour palette: a byte a texel.
            4 => match self.texel(vram, address) {
                Some(byte) => {
                    let index = u32::from(byte);
                    if polygon.transparent0 && index == 0 {
                        return 0;
                    }
                    match palette(index) {
                        Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                        None => 0,
                    }
                }
                None => 0,
            },
            // 4x4 compressed: a 32-byte block holds the texels and the palette base of the tile.
            5 => {
                let tile = (t / 4) * (size_s / 4) + s / 4;
                let Some(byte) = self.texel(vram, polygon.texture_addr + (tile * 4 + t % 4) as u32)
                else {
                    return 0;
                };
                let index = u32::from((byte >> ((s % 4) * 2)) & 0x03);

                // The tile's palette base, and its interpolation mode, live in slot 1's block.
                let base = 0x20000
                    + (polygon.texture_addr % 0x20000) / 2
                    + if polygon.texture_addr / 0x20000 == 2 {
                        0x10000
                    } else {
                        0
                    };
                let Some(lo) = self.texel(vram, base + tile as u32 * 2) else {
                    return 0;
                };
                let hi = self.texel(vram, base + tile as u32 * 2 + 1).unwrap_or(0);
                let pal_base = u32::from(lo) | u32::from(hi) << 8;
                let palette = |index: u32| {
                    self.palette_word(vram, palette_addr + (pal_base & 0x3FFF) * 4 + index * 2)
                };

                // Return the palette colour, transparent, or interpolated, as the mode says.
                match pal_base >> 14 {
                    0 => {
                        if index == 3 {
                            return 0;
                        }
                        match palette(index) {
                            Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                            None => 0,
                        }
                    }
                    1 => match index {
                        2 => interpolate_color(
                            rgba5_to_rgba6((0x1F << 15) | u32::from(palette(0).unwrap_or(0))),
                            rgba5_to_rgba6((0x1F << 15) | u32::from(palette(1).unwrap_or(0))),
                            0,
                            1,
                            2,
                        ),
                        3 => 0,
                        _ => match palette(index) {
                            Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                            None => 0,
                        },
                    },
                    2 => match palette(index) {
                        Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                        None => 0,
                    },
                    _ => match index {
                        2 => interpolate_color(
                            rgba5_to_rgba6((0x1F << 15) | u32::from(palette(0).unwrap_or(0))),
                            rgba5_to_rgba6((0x1F << 15) | u32::from(palette(1).unwrap_or(0))),
                            0,
                            3,
                            8,
                        ),
                        3 => interpolate_color(
                            rgba5_to_rgba6((0x1F << 15) | u32::from(palette(0).unwrap_or(0))),
                            rgba5_to_rgba6((0x1F << 15) | u32::from(palette(1).unwrap_or(0))),
                            0,
                            5,
                            8,
                        ),
                        _ => match palette(index) {
                            Some(color) => rgba5_to_rgba6((0x1F << 15) | u32::from(color)),
                            None => 0,
                        },
                    },
                }
            }
            // A5I3: five bits of alpha, three of palette index.
            6 => match self.texel(vram, address) {
                Some(byte) => {
                    let index = u32::from(byte & 0x07);
                    let alpha = u32::from(byte >> 3);
                    let color = palette(index).unwrap_or(0) & !0x8000;
                    rgba5_to_rgba6((alpha << 15) | u32::from(color))
                }
                None => 0,
            },
            // Direct colour: a 15-bit colour a texel, its top bit the alpha.
            _ => match self.texel(vram, polygon.texture_addr + (t * size_s + s) as u32 * 2) {
                Some(lo) => {
                    let hi = self
                        .texel(vram, polygon.texture_addr + (t * size_s + s) as u32 * 2 + 1)
                        .unwrap_or(0);
                    let color = u32::from(lo) | u32::from(hi) << 8;
                    let alpha = if color & 0x8000 != 0 { 0x1F } else { 0 };
                    rgba5_to_rgba6((alpha << 15) | color)
                }
                None => 0,
            },
        }
    }

    /// One byte of the texture memory a 3D address points into, or nothing when unmapped.
    fn texel(&self, vram: &Vram, address: u32) -> Option<u8> {
        vram.texture(address)
            .map(|bank| bank[(address & 0x1FFFF) as usize])
    }

    /// One 16-bit palette entry of the 3D palette memory, or nothing when unmapped.
    fn palette_word(&self, vram: &Vram, address: u32) -> Option<u16> {
        let bank = vram.palette3d(address)?;
        let at = (address & 0x3FFF) as usize;
        let lo = u32::from(*bank.get(at).unwrap_or(&0));
        let hi = u32::from(*bank.get(at + 1).unwrap_or(&0));
        Some((lo | hi << 8) as u16)
    }

    /// The state the renderer keeps between frames: the registers and the draw cursor (the dirty
    /// flag and how many lines of the current frame are drawn), not the picture.
    pub fn state(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.disp3d_cnt.to_le_bytes());
        for color in &self.edge_color {
            out.extend_from_slice(&color.to_le_bytes());
        }
        out.extend_from_slice(&self.clear_color.to_le_bytes());
        out.extend_from_slice(&self.clear_depth.to_le_bytes());
        out.extend_from_slice(&self.fog_color.to_le_bytes());
        out.extend_from_slice(&self.fog_offset.to_le_bytes());
        out.extend_from_slice(&self.fog_table);
        for entry in &self.toon_table {
            out.extend_from_slice(&entry.to_le_bytes());
        }
        out.push(u8::from(self.dirty));
        out.push(self.drawn);
    }

    pub const fn state_len() -> usize {
        2 + 8 * 2 + 4 + 2 + 4 + 2 + 32 + 32 * 2 + 2
    }

    pub fn load_state(&mut self, bytes: &[u8]) -> Option<usize> {
        if bytes.len() < Self::state_len() {
            return None;
        }
        let cursor = Self::state_len() - 1;
        if usize::from(bytes[cursor]) > HEIGHT {
            return None;
        }
        let mut at = 0;
        let word = |at: &mut usize| {
            let value = u16::from_le_bytes([bytes[*at], bytes[*at + 1]]);
            *at += 2;
            value
        };
        self.disp3d_cnt = word(&mut at);
        for color in &mut self.edge_color {
            *color = word(&mut at);
        }
        self.clear_color =
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        at += 4;
        self.clear_depth = word(&mut at);
        self.fog_color =
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        at += 4;
        self.fog_offset = word(&mut at);
        self.fog_table.copy_from_slice(&bytes[at..at + 32]);
        at += 32;
        for entry in &mut self.toon_table {
            *entry = word(&mut at);
        }
        self.dirty = bytes[cursor - 1] != 0;
        self.drawn = bytes[cursor];
        // The picture is not in the blob: whatever this machine drew before is stale.
        self.stale = true;
        at += 2;
        Some(at)
    }

    /// Writes `DISP3DCNT`: the error bits are acknowledged by writing ones, the rest by mask.
    pub fn write_disp3dcnt(&mut self, mask: u16, value: u16) {
        if value & (1 << 12) != 0 {
            self.disp3d_cnt &= !(1 << 12);
        }
        if value & (1 << 13) != 0 {
            self.disp3d_cnt &= !(1 << 13);
        }
        let mask = mask & 0x4FFF;
        if value & mask == self.disp3d_cnt & mask {
            return;
        }
        self.disp3d_cnt = (self.disp3d_cnt & !mask) | (value & mask);
        self.invalidate();
    }

    pub fn write_edge_color(&mut self, index: usize, mask: u16, value: u16) {
        let mask = mask & 0x7FFF;
        let color = &mut self.edge_color[index & 7];
        if value & mask == *color & mask {
            return;
        }
        *color = (*color & !mask) | (value & mask);
        self.invalidate();
    }

    pub fn write_clear_color(&mut self, mask: u32, value: u32) {
        let mask = mask & 0x3F1F_FFFF;
        if value & mask == self.clear_color & mask {
            return;
        }
        self.clear_color = (self.clear_color & !mask) | (value & mask);
        self.invalidate();
    }

    pub fn write_clear_depth(&mut self, mask: u16, value: u16) {
        let mask = mask & 0x7FFF;
        if value & mask == self.clear_depth & mask {
            return;
        }
        self.clear_depth = (self.clear_depth & !mask) | (value & mask);
        self.invalidate();
    }

    pub fn write_fog_color(&mut self, mask: u32, value: u32) {
        let mask = mask & 0x001F_7FFF;
        if value & mask == self.fog_color & mask {
            return;
        }
        self.fog_color = (self.fog_color & !mask) | (value & mask);
        self.invalidate();
    }

    pub fn write_fog_offset(&mut self, mask: u16, value: u16) {
        let mask = mask & 0x7FFF;
        if value & mask == self.fog_offset & mask {
            return;
        }
        self.fog_offset = (self.fog_offset & !mask) | (value & mask);
        self.invalidate();
    }

    pub fn write_fog_table(&mut self, index: usize, value: u8) {
        let entry = &mut self.fog_table[index & 0x1F];
        if value & 0x7F == *entry {
            return;
        }
        *entry = value & 0x7F;
        self.invalidate();
    }

    pub fn write_toon_table(&mut self, index: usize, mask: u16, value: u16) {
        let mask = mask & 0x7FFF;
        let entry = &mut self.toon_table[index & 0x1F];
        if value & mask == *entry & mask {
            return;
        }
        *entry = (*entry & !mask) | (value & mask);
        self.invalidate();
    }
}

impl Default for Raster {
    fn default() -> Raster {
        Raster::new()
    }
}

/// A vertex pair's X and Y coordinates, as the edge interpolation wants them.
fn edge_x_y(verts: &[Vertex; 10], v: &[usize; 4], first: usize) -> (u32, u32, u32, u32) {
    (
        verts[v[first]].x as u32,
        verts[v[first + 1]].x as u32,
        verts[v[first]].y as u32,
        verts[v[first + 1]].y as u32,
    )
}

/// Blends a texel with the interpolated vertex colour, the way the polygon's mode says.
fn blend_texel(texel: u32, color: u32, mode: u8, toon: &[u16; 32], disp3d_cnt: u16) -> u32 {
    match mode {
        // Modulation: each channel of the texel scales the vertex colour.
        0 => {
            let channel = |shift: u32| {
                ((((texel >> shift) & 0x3F) + 1) * (((color >> shift) & 0x3F) + 1) - 1) / 64
            };
            (channel(18) << 18) | (channel(12) << 12) | (channel(6) << 6) | channel(0)
        }
        // Decal, and the shadow polygons that share its blend.
        1 | 3 => {
            let alpha = (texel >> 18) & 0x3F;
            let channel = |shift: u32| {
                (((texel >> shift) & 0x3F) * alpha + ((color >> shift) & 0x3F) * (63 - alpha)) / 64
            };
            (((color >> 18) & 0x3F) << 18) | (channel(12) << 12) | (channel(6) << 6) | channel(0)
        }
        // Toon or highlight, from the ramp entry the red channel picks.
        _ => {
            let ramp = rgba5_to_rgba6(u32::from(toon[(color & 0x3F) as usize / 2]));
            let channel = |shift: u32| {
                if disp3d_cnt & (1 << 1) != 0 {
                    // Highlight: a modulated texel, brightened by the ramp.
                    let value = ((((texel >> shift) & 0x3F) + 1) * (((color >> shift) & 0x3F) + 1)
                        - 1)
                        / 64
                        + ((ramp >> shift) & 0x3F);
                    value.min(63)
                } else {
                    // Toon: the ramp itself, modulated by the texel.
                    ((((texel >> shift) & 0x3F) + 1) * (((ramp >> shift) & 0x3F) + 1) - 1) / 64
                }
            };
            let alpha = ((((texel >> 18) & 0x3F) + 1) * (((color >> 18) & 0x3F) + 1) - 1) / 64;
            (alpha << 18) | (channel(12) << 12) | (channel(6) << 6) | channel(0)
        }
    }
}

/// Toon or highlight shading for a polygon with no texture.
fn shade_toon(color: u32, toon: &[u16; 32], disp3d_cnt: u16) -> u32 {
    let ramp = rgba5_to_rgba6(u32::from(toon[(color & 0x3F) as usize / 2]));
    let channel = |shift: u32| {
        if disp3d_cnt & (1 << 1) != 0 {
            (((color >> shift) & 0x3F) + ((ramp >> shift) & 0x3F)).min(63)
        } else {
            (ramp >> shift) & 0x3F
        }
    };
    (color & 0xFC_0000) | (channel(12) << 12) | (channel(6) << 6) | channel(0)
}

/// Five bits a channel become six, the way the 3D engine expands a palette colour: doubled, and
/// nudged up once when it was not zero.
fn rgba5_to_rgba6(color: u32) -> u32 {
    let channel = |shift: u32| {
        let mut value = ((color >> shift) & 0x1F) * 2;
        if value > 0 {
            value += 1;
        }
        value
    };
    (channel(15) << 18) | (channel(10) << 12) | (channel(5) << 6) | channel(0)
}

/// Interpolates a value along an edge, without the division when x is outside it.
fn interpolate_linear(v1: u32, v2: u32, x1: u32, x: u32, x2: u32) -> u32 {
    if x <= x1 {
        return v1;
    }
    if x >= x2 {
        return v2;
    }
    if x2 <= x1 {
        return v1;
    }
    if v1 <= v2 {
        v1 + (v2 - v1).wrapping_mul(x - x1) / (x2 - x1)
    } else {
        v2 + (v1 - v2).wrapping_mul(x2 - x) / (x2 - x1)
    }
}

/// Interpolates backwards from a positive edge: the negative-edge form.
fn interpolate_lin_rev(v1: u32, v2: u32, x1: u32, x: u32, x2: u32) -> u32 {
    if x <= x1 {
        return v1;
    }
    if x >= x2 {
        return v2;
    }
    if x2 <= x1 {
        return v1;
    }
    if v1 <= v2 {
        v2 - (v2 - v1).wrapping_mul(x2 - x) / (x2 - x1)
    } else {
        v1 - (v1 - v2).wrapping_mul(x - x1) / (x2 - x1)
    }
}

/// Interpolates with a pre-computed perspective factor of `1 << shift` steps.
fn interpolate_factor(factor: u32, shift: u32, v1: u32, v2: u32) -> u32 {
    if v1 <= v2 {
        v1 + ((v2 - v1).wrapping_mul(factor) >> shift)
    } else {
        v2 + ((v1 - v2).wrapping_mul((1 << shift) - factor) >> shift)
    }
}

/// Interpolates a colour across a span, keeping the larger alpha of the two ends.
fn interpolate_color(c1: u32, c2: u32, x1: u32, x: u32, x2: u32) -> u32 {
    let r = interpolate_linear(c1 & 0x3F, c2 & 0x3F, x1, x, x2);
    let g = interpolate_linear((c1 >> 6) & 0x3F, (c2 >> 6) & 0x3F, x1, x, x2);
    let b = interpolate_linear((c1 >> 12) & 0x3F, (c2 >> 12) & 0x3F, x1, x, x2);
    let a = ((c1 >> 18) & 0x3F).max((c2 >> 18) & 0x3F);
    (a << 18) | (b << 12) | (g << 6) | r
}

#[cfg(test)]
mod tests {
    use super::{HEIGHT, Raster, Vram};

    /// The draw cursor and dirty flag are in the state, the cursor steps with `render_line`, and
    /// a cursor past the picture is refused without touching the raster.
    #[test]
    fn the_raster_draw_cursor_round_trips_and_refuses_a_cursor_past_the_picture() {
        let mut raster = Raster::new();
        raster.start_frame(&[], &[]);
        assert!(!raster.drawing(), "a fresh frame has drawn nothing");
        raster.render_line(0, &[], &[], &Vram::new());
        assert!(raster.drawing());
        assert_eq!(usize::from(raster.drawn), 2, "line 0 brings raw 0 and 1");
        raster.render_line(100, &[], &[], &Vram::new());
        assert_eq!(
            usize::from(raster.drawn),
            2,
            "a line out of order is ignored"
        );
        for line in 1..=HEIGHT - 1 {
            raster.render_line(line, &[], &[], &Vram::new());
        }
        assert_eq!(usize::from(raster.drawn), HEIGHT);

        let mut state = Vec::new();
        raster.state(&mut state);
        assert_eq!(state.len(), Raster::state_len());

        let mut back = Raster::new();
        assert_eq!(back.load_state(&state), Some(state.len()));
        assert_eq!(usize::from(back.drawn), HEIGHT);
        assert!(!back.dirty());
        let mut again = Vec::new();
        back.state(&mut again);
        assert_eq!(again, state, "cursor and dirty flag survive a round trip");

        raster.invalidate();
        raster.drawn = 101;
        let mut marked = Vec::new();
        raster.state(&mut marked);
        let mut restored = Raster::new();
        assert_eq!(restored.load_state(&marked), Some(marked.len()));
        assert!(restored.dirty());
        assert_eq!(restored.drawn, 101);

        let mut malformed = marked.clone();
        let last = malformed.len() - 1;
        malformed[last] = HEIGHT as u8 + 1;
        let mut untouched = Raster::new();
        assert_eq!(untouched.load_state(&malformed), None);
        let mut after = Vec::new();
        untouched.state(&mut after);
        let mut fresh = Vec::new();
        Raster::new().state(&mut fresh);
        assert_eq!(after, fresh, "a refused state leaves the raster unchanged");
    }
}
