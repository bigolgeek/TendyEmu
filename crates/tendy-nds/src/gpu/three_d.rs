// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/gpu/.
//
// Upstream notice (src/core/gpu/gpu_3d.cpp at that commit):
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

//! The geometry engine (`05-ds.md` §6.1): the command FIFO, the matrix stacks, vertices, clipping
//! and lighting.
//!
//! A game talks to it with 32-bit writes to Engine A's page: the packed-command FIFO at
//! `$04000400`-`$0400043C` and the direct command ports at `$04000440`-`$040005C8`. The commands
//! turn into a frame's polygon list — up to 2,048 polygons of up to 6,144 vertices — which
//! [`ThreeD::polygons`] publishes at V-Blank. Turning that list into pixels is the software
//! rasterizer's job (S7); this module produces no pixels of its own.
//!
//! GBATEK, *DS 3D Geometry Engine*: matrices are 4×4 in 1.12 fixed point with the translation in
//! the last row, so `4096` is one. A vertex is multiplied by the clip matrix (projection ×
//! position), clipped against the six view planes, then projected into the viewport.
//!
//! **The engine runs between instructions, not during one.** NooDS schedules a batch of commands
//! (`GPU3D_BATCH`, 32 cycles at two cycles a command) and runs it asynchronously; here
//! [`ThreeD::pump`] runs whatever the FIFO can execute each time the ARM9 finishes an instruction.
//! The status bits a game polls (`GXSTAT`), the half-empty DMA request and the GXFIFO interrupt are
//! all modelled.
//!
//! GBATEK, *DS 3D Geometry Commands*: "The FIFO has 256 entries, additionally, there is a PIPE
//! with four entries (giving a total of 260 entries). ... If the FIFO is full, then a wait is
//! generated until data is removed from the FIFO, ie. the STR opcode gets freezed, during the
//! wait, the bus cannot be used even by DMA, interrupts, or by the NDS7 CPU." A word that does
//! not fit is held by the GPU and the machine freezes the producers until the engine drains at
//! its documented command cycle cost on emulated time.

use std::collections::VecDeque;

use super::{SCREEN_HEIGHT, SCREEN_WIDTH};

/// The vertex RAM's capacity: 6,144 vertices a frame.
pub const VERTICES: usize = 6144;
/// The polygon RAM's capacity: 2,048 polygons a frame.
pub const POLYGONS: usize = 2048;
/// A batch is 32 cycles and a command takes two.
const BATCH_CYCLES: u32 = 32;
/// GBATEK, *DS 3D Geometry Commands*: "The FIFO has 256 entries, additionally, there is a PIPE
/// with four entries (giving a total of 260 entries)."
pub const FIFO_ENTRIES: u32 = 256;
/// `GXSTAT`'s "commands executing", "FIFO empty" and "FIFO less than half full" flags.
const EXECUTING: u32 = 1 << 27;
const EMPTY: u32 = 1 << 26;
const HALF_FULL: u32 = 1 << 25;
/// `GXSTAT` bit 13: the projection stack's single slot is occupied.
const PROJECTION_STACK: u32 = 1 << 13;
/// `GXSTAT` bits 8–12: the position/vector stack's pointer.
const STACK_POINTER: u32 = 0x1F << 8;
/// `GXSTAT` bit 15: a matrix stack overflow or underflow was reported.
const STACK_ERROR: u32 = 1 << 15;

/// One queued command: its byte and one parameter.
#[derive(Clone, Copy, Default)]
struct Entry {
    command: u8,
    param: u32,
}

/// A 4×4 matrix in 1.12 fixed point, row-major, the translation in the last row.
#[derive(Clone, Copy)]
struct Matrix {
    data: [i32; 16],
}

impl Default for Matrix {
    fn default() -> Matrix {
        let mut data = [0; 16];
        data[0] = 1 << 12;
        data[5] = 1 << 12;
        data[10] = 1 << 12;
        data[15] = 1 << 12;
        Matrix { data }
    }
}

impl Matrix {
    /// `self × other`, one row of `self` at a time, each term scaled back down by 12 bits.
    fn mul(&self, other: &Matrix) -> Matrix {
        let mut result = Matrix { data: [0; 16] };
        for y in 0..4 {
            for x in 0..4 {
                let mut sum = 0i64;
                for k in 0..4 {
                    sum += i64::from(self.data[y * 4 + k]) * i64::from(other.data[k * 4 + x]);
                }
                result.data[y * 4 + x] = (sum >> 12) as i32;
            }
        }
        result
    }
}

/// A direction in 1.12 fixed point.
#[derive(Clone, Copy, Default)]
struct Vector {
    x: i32,
    y: i32,
    z: i32,
}

impl Vector {
    fn dot(&self, other: &Vector) -> i32 {
        let x = i64::from(self.x) * i64::from(other.x);
        let y = i64::from(self.y) * i64::from(other.y);
        let z = i64::from(self.z) * i64::from(other.z);
        ((x + y + z) >> 12) as i32
    }

    /// A row vector through a matrix: each output component is the dot of `self` with a column.
    fn mul(&self, mtx: &Matrix) -> Vector {
        let d = &mtx.data;
        let (x, y, z) = (i64::from(self.x), i64::from(self.y), i64::from(self.z));
        Vector {
            x: ((x * i64::from(d[0]) + y * i64::from(d[4]) + z * i64::from(d[8])) >> 12) as i32,
            y: ((x * i64::from(d[1]) + y * i64::from(d[5]) + z * i64::from(d[9])) >> 12) as i32,
            z: ((x * i64::from(d[2]) + y * i64::from(d[6]) + z * i64::from(d[10])) >> 12) as i32,
        }
    }
}

/// A vertex: clip-space position and `w`, the texture coordinates and an RGB6 colour.
#[derive(Clone, Copy, Default)]
pub struct Vertex {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub w: i32,
    pub s: i16,
    pub t: i16,
    pub color: u32,
}

impl Vertex {
    /// A vertex through a matrix, `w` included: the perspective divide happens later.
    fn mul(&self, mtx: &Matrix) -> Vertex {
        let d = &mtx.data;
        let (x, y, z, w) = (
            i64::from(self.x),
            i64::from(self.y),
            i64::from(self.z),
            i64::from(self.w),
        );
        Vertex {
            x: ((x * i64::from(d[0])
                + y * i64::from(d[4])
                + z * i64::from(d[8])
                + w * i64::from(d[12]))
                >> 12) as i32,
            y: ((x * i64::from(d[1])
                + y * i64::from(d[5])
                + z * i64::from(d[9])
                + w * i64::from(d[13]))
                >> 12) as i32,
            z: ((x * i64::from(d[2])
                + y * i64::from(d[6])
                + z * i64::from(d[10])
                + w * i64::from(d[14]))
                >> 12) as i32,
            w: ((x * i64::from(d[3])
                + y * i64::from(d[7])
                + z * i64::from(d[11])
                + w * i64::from(d[15]))
                >> 12) as i32,
            s: self.s,
            t: self.t,
            color: self.color,
        }
    }
}

/// A finished polygon, as the rasterizer reads it (S7): its vertices' range, its state and the
/// texture and palette addresses the game set.
#[derive(Clone, Copy, Default)]
pub struct Polygon {
    pub texture_addr: u32,
    pub palette_addr: u32,
    pub size_s: u16,
    pub size_t: u16,
    pub texture_fmt: u8,
    pub repeat_s: bool,
    pub repeat_t: bool,
    pub flip_s: bool,
    pub flip_t: bool,
    pub transparent0: bool,
    /// The first vertex in the frame's vertex list.
    pub vertices: u16,
    pub size: u8,
    /// The precision shift the rasterizer applies to `w` (GBATEK, *W-Buffering*).
    pub w_shift: i8,
    pub w_buffer: bool,
    /// A strip that was clipped into triangles.
    pub crossed: bool,
    pub clockwise: bool,
    /// 0 modulation, 1 decal, 2 toon, 3 highlight.
    pub mode: u8,
    pub alpha: u8,
    pub id: u8,
    pub trans_new_depth: bool,
    pub depth_test_equal: bool,
    pub fog: bool,
}

/// A 10-bit signed component of a command, which arrives left-aligned and is sign-extended from
/// its sixteenth bit.
fn left_aligned(field: u32) -> i16 {
    (field << 6) as u16 as i16
}

/// The low half of a word as a signed 16-bit coordinate.
fn low16(word: u32) -> i32 {
    i32::from(word as u16 as i16)
}

/// The high half of a word as a signed 16-bit coordinate.
fn high16(word: u32) -> i32 {
    i32::from((word >> 16) as u16 as i16)
}

/// A 15-bit colour as the engine's RGB6, each channel doubled and the low bit set when present.
fn rgb5_to_rgb6(color: u16) -> u32 {
    let mut r = u32::from(color & 0x1F) * 2;
    let mut g = u32::from((color >> 5) & 0x1F) * 2;
    let mut b = u32::from((color >> 10) & 0x1F) * 2;
    if r > 0 {
        r += 1;
    }
    if g > 0 {
        g += 1;
    }
    if b > 0 {
        b += 1;
    }
    (b << 12) | (g << 6) | r
}

/// How many parameters a command takes (`gpu_3d.cpp`'s `paramCounts`). Commands with none of their
/// own take their single parameter from the entry; anything not listed does nothing.
fn param_count(command: u8) -> usize {
    match command {
        0x16 | 0x18 => 16,
        0x17 | 0x19 => 12,
        0x1A => 9,
        0x1B | 0x1C | 0x70 => 3,
        0x23 | 0x71 => 2,
        0x34 => 32,
        0x10
        | 0x12..=0x14
        | 0x20..=0x22
        | 0x24..=0x2B
        | 0x30..=0x33
        | 0x40
        | 0x50
        | 0x60
        | 0x72 => 1,
        _ => 0,
    }
}

/// The documented execution time of a command in 33.51MHz cycles (GBATEK, *DS 3D Geometry
/// Commands*, "All cycle timings are counted in 33.51MHz units"), with `matrix_mode` the mode
/// in effect when the command runs: GBATEK, same page, "In MTX_MODE=2 (Simultanous Set),
/// MTX_MULT/TRANS take additional 30 cycles." NORMAL (0x21) is tabulated as 9* and the page
/// adds "NORMAL commands takes 9..12 cycles, depending on the number of enabled lights in
/// PolyAttr (Huh, 9..12 (four timings) cycles for 0..4 (five settings) lights?)" — the
/// footnote itself is unsure of the mapping, so the tabulated base 9 is used.
fn command_cycles(command: u8, matrix_mode: u8) -> u32 {
    let base = match command {
        0x10 | 0x20 | 0x22 | 0x29..=0x2B | 0x33 | 0x40 | 0x41 | 0x60 => 1,
        0x11 | 0x13 => 17,
        0x12 | 0x14 => 36,
        0x15 => 19,
        0x16 => 34,
        0x17 => 30,
        0x18 => 35,
        0x19 => 31,
        0x1A => 28,
        0x1B | 0x1C => 22,
        0x21 | 0x23 | 0x71 => 9,
        0x24..=0x28 => 8,
        0x30 | 0x31 => 4,
        0x32 => 6,
        0x34 => 32,
        0x50 => 392,
        0x70 => 103,
        0x72 => 5,
        _ => 1,
    };
    let extra = if matrix_mode == 2 && matches!(command, 0x18 | 0x19 | 0x1A | 0x1C) {
        30
    } else {
        0
    };
    base + extra
}

/// What the engine wants done outside itself after a batch, for the bus to act on.
#[derive(Clone, Copy, Default)]
pub struct Request {
    /// The FIFO has room again: the GXFIFO DMA channel's trigger.
    pub dma: bool,
    /// `GXSTAT`'s IRQ condition holds: the geometry interrupt.
    pub irq: bool,
}

/// The geometry engine of a Nintendo DS.
pub struct ThreeD {
    /// Queued commands, in arrival order.
    fifo: VecDeque<Entry>,
    /// Entries that ran as they arrived rather than through the queue (`gpu_3d.cpp`'s `pipeSize`).
    pipe_size: u32,
    /// `BOX_TEST`/`POS_TEST`/`VEC_TEST` commands still queued, for `GXSTAT` bit 0.
    test_queue: u32,
    /// `MTX_PUSH`/`MTX_POP` commands still queued, for `GXSTAT` bit 14.
    matrix_queue: u32,
    /// Set by `SWAP_BUFFERS`: the frame is complete, and nothing runs until V-Blank.
    halted: bool,
    /// A packed command word being received and how many of its parameters have arrived.
    gx_fifo: u32,
    gx_fifo_count: u8,
    gx_stat: u32,
    /// Set whenever a queue or `GXSTAT` change can give the machine's per-instruction poll
    /// something to do; cleared by [`ThreeD::polled`] once neither a batch nor the IRQ is up.
    poll_dirty: bool,

    /// 0 projection, 1 position, 2 position and direction, 3 texture.
    matrix_mode: u8,
    projection: Matrix,
    projection_stack: Matrix,
    coordinate: Matrix,
    coordinate_stack: [Matrix; 32],
    direction: Matrix,
    direction_stack: [Matrix; 32],
    texture: Matrix,
    texture_stack: Matrix,
    clip: Matrix,

    /// The frame being built, and the one the rasterizer reads.
    vertices_in: Box<[Vertex]>,
    vertices_out: Box<[Vertex]>,
    vertex_count_in: u16,
    vertex_count_out: u16,
    /// How many vertices have been projected into the viewport.
    process_count: u16,
    polygons_in: Box<[Polygon]>,
    polygons_out: Box<[Polygon]>,
    polygon_count_in: u16,
    polygon_count_out: u16,

    /// The vertex attributes the next vertex inherits.
    saved_vertex: Vertex,
    /// The polygon state the next polygon inherits.
    saved_polygon: Polygon,
    /// The untransformed texture coordinates.
    s: i16,
    t: i16,

    /// Vertices in the current list, its type (0 triangles, 1 quads, 2 strips, 3 quads as strips)
    /// and whether its winding has been decided.
    vertex_count: i32,
    clockwise: bool,
    polygon_type: u8,
    texture_coord_mode: u8,

    /// The attributes `BEGIN_VTXS` hands to the next polygon.
    polygon_attr: u32,
    enabled_lights: u8,
    render_back: bool,
    render_front: bool,

    diffuse_color: u32,
    ambient_color: u32,
    specular_color: u32,
    emission_color: u32,
    shininess_enabled: bool,
    light_vector: [Vector; 4],
    half_vector: [Vector; 4],
    light_color: [u32; 4],
    shininess: [u8; 128],

    /// The viewport in use and the one `VIEWPORT` set for the next list.
    viewport: [u16; 4],
    viewport_next: [u16; 4],

    pos_result: [i32; 4],
    vec_result: [i16; 3],
}

impl Default for ThreeD {
    fn default() -> ThreeD {
        ThreeD::new()
    }
}

impl ThreeD {
    pub fn new() -> ThreeD {
        ThreeD {
            fifo: VecDeque::new(),
            pipe_size: 0,
            test_queue: 0,
            matrix_queue: 0,
            halted: false,
            gx_fifo: 0,
            gx_fifo_count: 0,
            gx_stat: 0x0400_0000,
            poll_dirty: true,

            matrix_mode: 0,
            projection: Matrix::default(),
            projection_stack: Matrix::default(),
            coordinate: Matrix::default(),
            coordinate_stack: [Matrix::default(); 32],
            direction: Matrix::default(),
            direction_stack: [Matrix::default(); 32],
            texture: Matrix::default(),
            texture_stack: Matrix::default(),
            clip: Matrix::default(),

            vertices_in: vec![Vertex::default(); VERTICES].into_boxed_slice(),
            vertices_out: vec![Vertex::default(); VERTICES].into_boxed_slice(),
            vertex_count_in: 0,
            vertex_count_out: 0,
            process_count: 0,
            polygons_in: vec![Polygon::default(); POLYGONS].into_boxed_slice(),
            polygons_out: vec![Polygon::default(); POLYGONS].into_boxed_slice(),
            polygon_count_in: 0,
            polygon_count_out: 0,

            saved_vertex: Vertex::default(),
            saved_polygon: Polygon::default(),
            s: 0,
            t: 0,

            vertex_count: 0,
            clockwise: false,
            polygon_type: 0,
            texture_coord_mode: 0,

            polygon_attr: 0,
            enabled_lights: 0,
            render_back: false,
            render_front: false,

            diffuse_color: 0,
            ambient_color: 0,
            specular_color: 0,
            emission_color: 0,
            shininess_enabled: false,
            light_vector: [Vector::default(); 4],
            half_vector: [Vector::default(); 4],
            light_color: [0; 4],
            shininess: [0; 128],

            viewport: [0, 0, SCREEN_WIDTH as u16, SCREEN_HEIGHT as u16],
            viewport_next: [0, 0, SCREEN_WIDTH as u16, SCREEN_HEIGHT as u16],

            pos_result: [0; 4],
            vec_result: [0; 3],
        }
    }

    /// The frame the rasterizer draws: the polygons published at the last V-Blank.
    pub fn polygons(&self) -> &[Polygon] {
        &self.polygons_out[..self.polygon_count_out as usize]
    }

    /// That frame's vertices, which the polygons index.
    pub fn vertices(&self) -> &[Vertex] {
        &self.vertices_out[..self.vertex_count_out as usize]
    }

    /// Runs the commands the FIFO is holding and reports what the machine should do about it. A
    /// batch of up to sixteen commands runs per call, as NooDS schedules them; the loop keeps
    /// batching while more is ready, because one instruction is many cycles.
    pub fn pump(&mut self) -> Request {
        if !self.pending() {
            return Request::default();
        }
        let mut ran = false;
        while !self.halted && self.runnable() {
            self.run_batch();
            ran = true;
        }
        if !ran {
            return Request::default();
        }
        self.poll_dirty = true;

        // The status the batch leaves behind decides the DMA request and the interrupt.
        let dma = self.update_status();
        let irq = match self.gx_stat >> 30 {
            1 => self.gx_stat & HALF_FULL != 0,
            2 => self.gx_stat & EMPTY != 0,
            _ => false,
        };
        Request { dma, irq }
    }

    /// Projects the vertices added since the last call into the viewport: x is 9-bit, y 8-bit and
    /// z 24-bit. An invalid viewport wraps around, as the hardware's masks do.
    fn process_vertices(&mut self) {
        let [left, top, width, height] = self.viewport.map(i32::from);
        for i in self.process_count as usize..self.vertex_count_in as usize {
            let vertex = &mut self.vertices_in[i];
            if vertex.w == 0 {
                continue;
            }
            let w = i64::from(vertex.w);
            let x = (i64::from(vertex.x) + w) * i64::from(width) / (w * 2) + i64::from(left);
            let y = (-i64::from(vertex.y) + w) * i64::from(height) / (w * 2) + i64::from(top);
            let z = (i64::from(vertex.z) << 14) / w + 0x3FFF;
            vertex.x = (x as i32) & 0x1FF;
            vertex.y = (y as i32) & 0xFF;
            vertex.z = (z as i32).wrapping_shl(9);
        }
        self.process_count = self.vertex_count_in;
        self.viewport = self.viewport_next;
    }

    /// V-Blank's half of `SWAP_BUFFERS`: project the frame's vertices and publish it. Nothing
    /// happens until a game has asked for a swap.
    pub fn swap_buffers(&mut self) {
        if !self.halted {
            return;
        }
        self.process_vertices();
        self.process_count = 0;

        // Pick the precision shift each polygon's `w` values need to fit in 16 bits.
        for i in 0..self.polygon_count_in as usize {
            let polygon = &mut self.polygons_in[i];
            let mut value = self.vertices_in[polygon.vertices as usize].w as u32;
            for j in 1..polygon.size as usize {
                let w = self.vertices_in[polygon.vertices as usize + j].w as u32;
                if w > value {
                    value = w;
                }
            }
            while (value >> polygon.w_shift.max(0)) > 0xFFFF {
                polygon.w_shift += 4;
            }
            if polygon.w_shift == 0 && value != 0 {
                while value << (4 - i32::from(polygon.w_shift)) <= 0xFFFF {
                    polygon.w_shift -= 4;
                }
            }
        }

        std::mem::swap(&mut self.vertices_out, &mut self.vertices_in);
        self.vertex_count_out = self.vertex_count_in;
        self.vertex_count_in = 0;
        self.vertex_count = 0;
        std::mem::swap(&mut self.polygons_out, &mut self.polygons_in);
        self.polygon_count_out = self.polygon_count_in;
        self.polygon_count_in = 0;

        // Unhalt the engine: whatever queued behind SWAP_BUFFERS runs from the next pump.
        self.halted = false;
        self.poll_dirty = true;
    }

    /// The number of 40-bit entries in the FIFO itself, excluding the four-entry PIPE: `GXSTAT`
    /// bits 16-24 (GBATEK, *DS 3D Status*: "Number of 40bit-entries in Command FIFO (0..256)").
    #[inline]
    pub fn fifo_entries(&self) -> u32 {
        self.fifo.len().saturating_sub(self.pipe_size as usize) as u32
    }

    /// True when `needed` more entries fit without passing the FIFO's 256-entry capacity.
    #[inline]
    pub fn fifo_has_room(&self, needed: u32) -> bool {
        self.fifo_entries() + needed <= FIFO_ENTRIES
    }

    /// How many 40-bit entries a word written to `$04000400` would add: the parameter of an
    /// unfinished command, then any zero-parameter commands packed behind it. Mirrors
    /// [`ThreeD::write_fifo`] without changing the engine.
    pub fn fifo_word_entries(&self, value: u32) -> u32 {
        let mut gx_fifo = self.gx_fifo;
        let mut entries = 0;
        if gx_fifo == 0 {
            gx_fifo = value;
        } else {
            entries += 1;
            if self.gx_fifo_count as usize + 1 == param_count(gx_fifo as u8) {
                gx_fifo >>= 8;
            }
        }
        while gx_fifo != 0 && param_count(gx_fifo as u8) == 0 {
            entries += 1;
            gx_fifo >>= 8;
        }
        entries
    }

    /// Runs the next complete command at its documented cost and returns that cost in ARM9 cycles
    /// (GBATEK's 33.51MHz units, doubled for the 67.03MHz ARM9). `None` while the engine is halted
    /// on `SWAP_BUFFERS` or the front command is still missing parameters.
    pub fn run_timed(&mut self) -> Option<u32> {
        if !self.pending() {
            return None;
        }
        let command = self.fifo.front()?.command;
        let matrix_mode = self.matrix_mode;
        if !self.run_front() {
            return None;
        }
        Some(command_cycles(command, matrix_mode) * 2)
    }

    /// Recomputes `GXSTAT` and returns the machine's requests, for a stalled step that ran
    /// commands without going through [`ThreeD::pump`].
    pub fn refresh(&mut self) -> Request {
        self.poll_dirty = true;
        let dma = self.update_status();
        let irq = match self.gx_stat >> 30 {
            1 => self.gx_stat & HALF_FULL != 0,
            2 => self.gx_stat & EMPTY != 0,
            _ => false,
        };
        Request { dma, irq }
    }

    /// True when the machine should poll the engine this instruction: something changed its
    /// queue or `GXSTAT` since the last poll, a batch is runnable, or its IRQ level is up.
    #[inline]
    pub fn needs_poll(&self) -> bool {
        self.poll_dirty
    }

    /// The machine has just polled: stay dirty only while a batch is runnable or the `GXSTAT`
    /// IRQ condition holds, since either needs acting on again next instruction.
    #[inline]
    pub fn polled(&mut self) {
        self.poll_dirty = self.pending() || self.irq();
    }

    /// `GXSTAT`'s interrupt condition, IRQ 21.
    pub fn irq(&self) -> bool {
        match self.gx_stat >> 30 {
            1 => self.gx_stat & HALF_FULL != 0,
            2 => self.gx_stat & EMPTY != 0,
            _ => false,
        }
    }

    /// `GXSTAT` bit 25: the FIFO is less than half full. It is a request level, not an event:
    /// the GXFIFO DMA channel moves while it is set (GBATEK, "GXFIFO Access via DMA").
    pub fn half_full(&self) -> bool {
        self.gx_stat & HALF_FULL != 0
    }

    /// A word to `$04000400`: the first is a packed command, the rest are its parameters.
    pub fn write_fifo(&mut self, value: u32) {
        if self.gx_fifo == 0 {
            self.gx_fifo = value;
        } else {
            self.add_entry(Entry {
                command: self.gx_fifo as u8,
                param: value,
            });
            self.gx_fifo_count += 1;
            if usize::from(self.gx_fifo_count) == param_count(self.gx_fifo as u8) {
                self.gx_fifo >>= 8;
                self.gx_fifo_count = 0;
            }
        }

        // Commands with no parameters that are packed behind this one run straight away.
        while self.gx_fifo != 0 && param_count(self.gx_fifo as u8) == 0 {
            self.add_entry(Entry {
                command: self.gx_fifo as u8,
                param: 0,
            });
            self.gx_fifo >>= 8;
        }
    }

    /// A write to one of the direct command ports: the same queue, one command at a time.
    pub fn write_direct(&mut self, command: u8, value: u32) {
        self.add_entry(Entry {
            command,
            param: value,
        });
    }

    /// `GXSTAT`: bit 15 clears the error flags and the projection stack pointer, bits 30-31 the
    /// interrupt mode.
    pub fn write_gx_stat(&mut self, value: u32) {
        self.poll_dirty = true;
        if value & (1 << 15) != 0 {
            self.gx_stat &= !0xA000;
        }
        let mask = 0xC000_0000;
        self.gx_stat = (self.gx_stat & !mask) | (value & mask);
    }

    /// One byte of the engine's read registers, or `None` when `offset` is not one of them.
    pub fn read_byte(&self, offset: usize) -> Option<u8> {
        let (value, shift) = match offset {
            0x600..=0x603 => (self.gx_stat, 8 * (offset - 0x600)),
            // RAM_COUNT: vertices in the frame being built, then polygons.
            0x604..=0x607 => (
                (u32::from(self.vertex_count_in) << 16) | u32::from(self.polygon_count_in),
                8 * (offset - 0x604),
            ),
            0x620..=0x62F => (
                self.pos_result[(offset - 0x620) / 4] as u32,
                8 * (offset & 3),
            ),
            // VEC_RESULT is eight 16-bit registers.
            0x630..=0x635 => (
                u32::from(self.vec_result[(offset - 0x630) / 2] as u16),
                8 * (offset & 1),
            ),
            0x640..=0x67F => (self.clip_result((offset - 0x640) / 4), 8 * (offset & 3)),
            0x680..=0x6A3 => {
                let index = (offset - 0x680) / 4;
                (
                    self.direction.data[(index / 3) * 4 + index % 3] as u32,
                    8 * (offset & 3),
                )
            }
            _ => return None,
        };
        Some((value >> shift) as u8)
    }

    /// One of `CLIPMTX_RESULT`'s sixteen words.
    fn clip_result(&self, index: usize) -> u32 {
        self.clip.data[index] as u32
    }

    /// Whether the command at the front of the queue has all its parameters.
    fn runnable(&self) -> bool {
        match self.fifo.front() {
            Some(entry) => self.fifo.len() >= param_count(entry.command).max(1),
            None => false,
        }
    }

    /// True when [`ThreeD::pump`] has a batch it could run: the caller's per-instruction fast
    /// path, so a machine that queued no geometry pays one compare rather than a call.
    #[inline]
    pub fn pending(&self) -> bool {
        !self.halted && self.runnable()
    }

    /// Runs the command at the front of the queue when all its parameters are present.
    fn run_front(&mut self) -> bool {
        let Some(entry) = self.fifo.front().copied() else {
            return false;
        };
        let count = param_count(entry.command);
        let takes = count.max(1);
        if self.fifo.len() < takes {
            return false;
        }
        let mut params = [0; 32];
        for slot in params.iter_mut().take(takes) {
            *slot = self.fifo.pop_front().map_or(0, |entry| entry.param);
        }
        self.execute(entry.command, entry, &params[..count]);

        // The pipe refills half of what it just ran; see NooDS's `pipeSize`.
        self.pipe_size = 4 - ((self.pipe_size + takes as u32) & 1);
        if self.pipe_size as usize > self.fifo.len() {
            self.pipe_size = self.fifo.len() as u32;
        }
        true
    }

    /// One batch: sixteen commands at most, stopping early when the next one is incomplete.
    fn run_batch(&mut self) {
        let mut cycles = 0;
        while cycles < BATCH_CYCLES {
            if !self.run_front() {
                return;
            }
            cycles += 2;
        }
    }

    /// Recomputes the FIFO's status flags and reports the DMA request: the FIFO has room again.
    fn update_status(&mut self) -> bool {
        let entries = self.fifo.len().saturating_sub(self.pipe_size as usize) as u32;
        self.gx_stat = (self.gx_stat & !0x01FF_0000) | (entries << 16);
        if entries == 0 {
            self.gx_stat |= EMPTY;
        } else {
            self.gx_stat &= !EMPTY;
        }
        if self.fifo.is_empty() {
            self.gx_stat &= !EXECUTING;
        }
        if entries < 128 && self.gx_stat & HALF_FULL == 0 {
            self.gx_stat |= HALF_FULL;
            return true;
        }
        false
    }

    /// Queues a command. The GPU only hands over a word while [`ThreeD::fifo_has_room`] says it
    /// fits; the machine freezes the producer otherwise.
    fn add_entry(&mut self, entry: Entry) {
        self.poll_dirty = true;
        let entries = self.fifo.len().saturating_sub(self.pipe_size as usize);
        if entries == 0 && self.pipe_size < 4 {
            // Straight into the pipe, as hardware does while the queue is empty.
            self.fifo.push_back(entry);
            self.pipe_size += 1;
            self.gx_stat |= EXECUTING;
        } else {
            self.fifo.push_back(entry);
            self.gx_stat = (self.gx_stat & !0x01FF_0000) | ((entries as u32 + 1) << 16);
            self.gx_stat &= !EMPTY;
            if entries + 1 >= 128 && self.gx_stat & HALF_FULL != 0 {
                self.gx_stat &= !HALF_FULL;
            }
        }

        match entry.command {
            // Pushes and pops take a while on hardware, and the tests report when they are done.
            0x11 | 0x12 => {
                self.matrix_queue = self.matrix_queue.wrapping_add(1);
                self.gx_stat |= 1 << 14;
            }
            0x70..=0x72 => {
                self.test_queue = self.test_queue.wrapping_add(1);
                self.gx_stat |= 1;
            }
            _ => {}
        }
    }

    /// Runs one command.
    fn execute(&mut self, command: u8, entry: Entry, params: &[u32]) {
        let param = entry.param;
        match command {
            0x10 => self.matrix_mode = (param & 3) as u8,
            0x11 => self.matrix_push(),
            0x12 => self.matrix_pop(param),
            0x13 => self.matrix_store(param),
            0x14 => self.matrix_restore(param),
            0x15 => self.set_matrix(Matrix::default()),
            0x16 => {
                let mut matrix = Matrix::default();
                for (value, slot) in params.iter().zip(matrix.data.iter_mut()) {
                    *slot = *value as i32;
                }
                self.set_matrix(matrix);
            }
            0x17 => {
                let mut matrix = Matrix::default();
                for row in 0..4 {
                    for column in 0..3 {
                        matrix.data[row * 4 + column] = params[row * 3 + column] as i32;
                    }
                }
                self.set_matrix(matrix);
            }
            0x18 => {
                let mut matrix = Matrix::default();
                for (value, slot) in params.iter().zip(matrix.data.iter_mut()) {
                    *slot = *value as i32;
                }
                self.mult_matrix(matrix);
            }
            0x19 => {
                let mut matrix = Matrix::default();
                for row in 0..4 {
                    for column in 0..3 {
                        matrix.data[row * 4 + column] = params[row * 3 + column] as i32;
                    }
                }
                self.mult_matrix(matrix);
            }
            0x1A => {
                let mut matrix = Matrix::default();
                for row in 0..3 {
                    for column in 0..3 {
                        matrix.data[row * 4 + column] = params[row * 3 + column] as i32;
                    }
                }
                self.mult_matrix(matrix);
            }
            0x1B => {
                let mut matrix = Matrix::default();
                for i in 0..3 {
                    matrix.data[i * 5] = params[i] as i32;
                }
                self.mult_matrix(matrix);
            }
            0x1C => {
                let mut matrix = Matrix::default();
                for i in 0..3 {
                    matrix.data[12 + i] = params[i] as i32;
                }
                self.mult_matrix(matrix);
            }
            0x20 => self.saved_vertex.color = rgb5_to_rgb6(param as u16),
            0x21 => self.normal(param),
            0x22 => self.tex_coord(param),
            0x23 => {
                self.saved_vertex.x = low16(params[0]);
                self.saved_vertex.y = high16(params[0]);
                self.saved_vertex.z = low16(params[1]);
                self.add_vertex();
            }
            0x24 => {
                self.saved_vertex.x = i32::from(left_aligned(param & 0x3FF));
                self.saved_vertex.y = i32::from(left_aligned((param >> 10) & 0x3FF));
                self.saved_vertex.z = i32::from(left_aligned((param >> 20) & 0x3FF));
                self.add_vertex();
            }
            0x25 => {
                self.saved_vertex.x = low16(param);
                self.saved_vertex.y = high16(param);
                self.add_vertex();
            }
            0x26 => {
                self.saved_vertex.x = low16(param);
                self.saved_vertex.z = high16(param);
                self.add_vertex();
            }
            0x27 => {
                self.saved_vertex.y = low16(param);
                self.saved_vertex.z = high16(param);
                self.add_vertex();
            }
            0x28 => {
                self.saved_vertex.x += (i32::from(left_aligned(param & 0x3FF)) / 8) >> 3;
                self.saved_vertex.y += (i32::from(left_aligned((param >> 10) & 0x3FF)) / 8) >> 3;
                self.saved_vertex.z += (i32::from(left_aligned((param >> 20) & 0x3FF)) / 8) >> 3;
                self.add_vertex();
            }
            0x29 => self.polygon_attr = param,
            0x2A => self.tex_image_param(param),
            0x2B => self.saved_polygon.palette_addr = param & 0x1FFF,
            0x30 => {
                self.diffuse_color = rgb5_to_rgb6(param as u16);
                self.ambient_color = rgb5_to_rgb6((param >> 16) as u16);
                if param & (1 << 15) != 0 {
                    self.saved_vertex.color = self.diffuse_color;
                }
            }
            0x31 => {
                self.specular_color = rgb5_to_rgb6(param as u16);
                self.emission_color = rgb5_to_rgb6((param >> 16) as u16);
                self.shininess_enabled = param & (1 << 15) != 0;
            }
            0x32 => self.light_vector(param),
            0x33 => self.light_color[(param >> 30) as usize] = rgb5_to_rgb6(param as u16),
            0x34 => {
                for i in 0..32 {
                    self.shininess[i * 4] = params[i] as u8;
                    self.shininess[i * 4 + 1] = (params[i] >> 8) as u8;
                    self.shininess[i * 4 + 2] = (params[i] >> 16) as u8;
                    self.shininess[i * 4 + 3] = (params[i] >> 24) as u8;
                }
            }
            0x40 => self.begin_vtxs(param),
            // END_VTXS: the list is finished by the next BEGIN_VTXS; nothing to do.
            0x41 => {}
            0x50 => {
                self.saved_polygon.w_buffer = param & 2 != 0;
                self.halted = true;
            }
            0x60 => self.viewport(param),
            0x70 => self.box_test(params),
            0x71 => self.pos_test(params),
            0x72 => self.vec_test(param),
            _ => {}
        }
    }

    /// Replaces the matrices of the current mode.
    fn set_matrix(&mut self, matrix: Matrix) {
        match self.matrix_mode {
            0 => self.projection = matrix,
            1 => self.coordinate = matrix,
            2 => {
                self.coordinate = matrix;
                self.direction = matrix;
            }
            _ => self.texture = matrix,
        }
        self.update_clip();
    }

    /// Multiplies the matrices of the current mode by `matrix`.
    fn mult_matrix(&mut self, matrix: Matrix) {
        match self.matrix_mode {
            0 => self.projection = matrix.mul(&self.projection),
            1 => self.coordinate = matrix.mul(&self.coordinate),
            2 => {
                self.coordinate = matrix.mul(&self.coordinate);
                self.direction = matrix.mul(&self.direction);
            }
            _ => self.texture = matrix.mul(&self.texture),
        }
        self.update_clip();
    }

    /// The clip matrix is the coordinate matrix through the projection. NooDS recomputes it when
    /// a result is read; doing it on every change is one multiply and keeps reads immutable.
    fn update_clip(&mut self) {
        if self.matrix_mode != 3 {
            self.clip = self.coordinate.mul(&self.projection);
        }
    }

    /// `MTX_PUSH` steps the mode's stack and copies the current matrix onto it.
    fn matrix_push(&mut self) {
        match self.matrix_mode {
            0 => {
                // The projection stack is a single slot; `GXSTAT` bit 13 says it is taken.
                if self.gx_stat & PROJECTION_STACK == 0 {
                    self.projection_stack = self.projection;
                    self.gx_stat |= PROJECTION_STACK;
                } else {
                    self.gx_stat |= STACK_ERROR;
                }
            }
            1 | 2 => {
                let pointer = (self.gx_stat >> 8) & 0x1F;
                // The last slot exists but pushing it still reports an overflow, as upstream does.
                if pointer >= 30 {
                    self.gx_stat |= STACK_ERROR;
                }
                if pointer < 31 {
                    self.coordinate_stack[pointer as usize] = self.coordinate;
                    self.direction_stack[pointer as usize] = self.direction;
                    self.gx_stat += 1 << 8;
                }
            }
            _ => self.texture_stack = self.texture,
        }
        self.matrix_queue = self.matrix_queue.wrapping_sub(1);
        if self.matrix_queue == 0 {
            self.gx_stat &= !(1 << 14);
        }
    }

    /// `MTX_POP` steps the mode's stack back by `count` — a signed six-bit field — and takes the
    /// matrix from the slot it lands on.
    fn matrix_pop(&mut self, count: u32) {
        let count = i32::from((((count << 2) as u8) as i8) >> 2);
        match self.matrix_mode {
            0 => {
                if self.gx_stat & PROJECTION_STACK != 0 {
                    self.gx_stat &= !PROJECTION_STACK;
                    self.projection = self.projection_stack;
                    self.update_clip();
                } else {
                    // Popping an empty projection stack is an underflow.
                    self.gx_stat |= STACK_ERROR;
                }
            }
            1 | 2 => {
                // The pointer wraps in eight bits, as upstream's `uint8_t` does.
                let pointer = (((self.gx_stat >> 8) & 0x1F) as i32 - count) as u8;
                if pointer >= 30 {
                    self.gx_stat |= STACK_ERROR;
                }
                if pointer < 31 {
                    self.gx_stat = (self.gx_stat & !STACK_POINTER) | (u32::from(pointer) << 8);
                    self.coordinate = self.coordinate_stack[pointer as usize];
                    self.direction = self.direction_stack[pointer as usize];
                    self.update_clip();
                }
            }
            _ => self.texture = self.texture_stack,
        }
        self.matrix_queue = self.matrix_queue.wrapping_sub(1);
        if self.matrix_queue == 0 {
            self.gx_stat &= !(1 << 14);
        }
    }

    /// `MTX_STORE`: copies the current matrix into a slot of the mode's stack.
    fn matrix_store(&mut self, index: u32) {
        match self.matrix_mode {
            0 => self.projection_stack = self.projection,
            1 | 2 => {
                let address = (index & 0x1F) as usize;
                if address == 31 {
                    self.gx_stat |= STACK_ERROR;
                }
                self.coordinate_stack[address] = self.coordinate;
                self.direction_stack[address] = self.direction;
            }
            _ => self.texture_stack = self.texture,
        }
    }

    /// `MTX_RESTORE`: takes the current matrix from a slot of the mode's stack.
    fn matrix_restore(&mut self, index: u32) {
        match self.matrix_mode {
            0 => self.projection = self.projection_stack,
            1 | 2 => {
                let address = (index & 0x1F) as usize;
                if address == 31 {
                    self.gx_stat |= STACK_ERROR;
                }
                self.coordinate = self.coordinate_stack[address];
                self.direction = self.direction_stack[address];
            }
            _ => self.texture = self.texture_stack,
        }
        self.update_clip();
    }

    /// `TEXIMAGE_PARAM`: the texture's address, size, format and coordinate source.
    fn tex_image_param(&mut self, param: u32) {
        self.saved_polygon.texture_addr = (param & 0xFFFF) << 3;
        self.saved_polygon.size_s = 8 << ((param >> 20) & 7);
        self.saved_polygon.size_t = 8 << ((param >> 23) & 7);
        self.saved_polygon.repeat_s = param & (1 << 16) != 0;
        self.saved_polygon.repeat_t = param & (1 << 17) != 0;
        self.saved_polygon.flip_s = param & (1 << 18) != 0;
        self.saved_polygon.flip_t = param & (1 << 19) != 0;
        self.saved_polygon.texture_fmt = ((param >> 26) & 7) as u8;
        self.saved_polygon.transparent0 = param & (1 << 29) != 0;
        self.texture_coord_mode = (param >> 30) as u8;
    }

    /// `NORMAL`: lights the next vertex, and turns it into texture coordinates in `NORMAL` mode.
    fn normal(&mut self, param: u32) {
        let mut normal = Vector {
            x: i32::from(left_aligned(param & 0x3FF)) >> 3,
            y: i32::from(left_aligned((param >> 10) & 0x3FF)) >> 3,
            z: i32::from(left_aligned((param >> 20) & 0x3FF)) >> 3,
        };
        if self.texture_coord_mode == 2 {
            let vertex = Vertex {
                x: normal.x,
                y: normal.y,
                z: normal.z,
                w: 1 << 12,
                ..Vertex::default()
            };
            let mut matrix = self.texture;
            matrix.data[12] = i32::from(self.s) << 12;
            matrix.data[13] = i32::from(self.t) << 12;
            let vertex = vertex.mul(&matrix);
            self.saved_vertex.s = (vertex.x >> 12) as i16;
            self.saved_vertex.t = (vertex.y >> 12) as i16;
        }

        // The normal goes through the directional matrix, so lighting is in view space.
        normal = normal.mul(&self.direction);
        self.saved_vertex.color = self.emission_color;

        // GBATEK's lighting pseudocode, translated term for term.
        for i in 0..4 {
            if self.enabled_lights & (1 << i) == 0 {
                continue;
            }
            let diffuse_level = (-self.light_vector[i].dot(&normal)).clamp(0, 1 << 12);
            let mut shininess_level = (-self.half_vector[i].dot(&normal)).clamp(0, 1 << 12);
            shininess_level = (shininess_level * shininess_level) >> 12;
            if self.shininess_enabled {
                // `shininessLevel >> 5` can reach 128 where the table ends; NooDS reads past it.
                let at = ((shininess_level >> 5) as usize).min(self.shininess.len() - 1);
                shininess_level = i32::from(self.shininess[at]) << 4;
            }

            let mut r = (self.saved_vertex.color & 0x3F) as i32;
            let mut g = ((self.saved_vertex.color >> 6) & 0x3F) as i32;
            let mut b = ((self.saved_vertex.color >> 12) & 0x3F) as i32;
            let light = self.light_color[i];
            for (channel, shift) in [(&mut r, 0), (&mut g, 6), (&mut b, 12)] {
                *channel += (((self.specular_color >> shift) & 0x3F) as i32
                    * ((light >> shift) & 0x3F) as i32
                    * shininess_level)
                    >> 18;
                *channel += (((self.diffuse_color >> shift) & 0x3F) as i32
                    * ((light >> shift) & 0x3F) as i32
                    * diffuse_level)
                    >> 18;
                *channel += (((self.ambient_color >> shift) & 0x3F) as i32
                    * ((light >> shift) & 0x3F) as i32)
                    >> 6;
            }

            let r = r.clamp(0, 0x3F) as u32;
            let g = g.clamp(0, 0x3F) as u32;
            let b = b.clamp(0, 0x3F) as u32;
            self.saved_vertex.color = (b << 12) | (g << 6) | r;
        }
    }

    /// `TEXCOORD`: the untransformed texture coordinates, or the transformed pair.
    fn tex_coord(&mut self, param: u32) {
        self.s = param as u16 as i16;
        self.t = (param >> 16) as u16 as i16;
        if self.texture_coord_mode == 1 {
            let vertex = Vertex {
                x: i32::from(self.s) << 8,
                y: i32::from(self.t) << 8,
                z: 1 << 8,
                w: 1 << 8,
                ..Vertex::default()
            };
            let vertex = vertex.mul(&self.texture);
            self.saved_vertex.s = (vertex.x >> 8) as i16;
            self.saved_vertex.t = (vertex.y >> 8) as i16;
        } else {
            self.saved_vertex.s = self.s;
            self.saved_vertex.t = self.t;
        }
    }

    /// `LIGHT_VECTOR`: one of the four light directions, turned into view space, with its half
    /// vector.
    fn light_vector(&mut self, param: u32) {
        let at = (param >> 30) as usize;
        let direction = Vector {
            x: i32::from(left_aligned(param & 0x3FF)) >> 3,
            y: i32::from(left_aligned((param >> 10) & 0x3FF)) >> 3,
            z: i32::from(left_aligned((param >> 20) & 0x3FF)) >> 3,
        };
        self.light_vector[at] = direction.mul(&self.direction);
        self.half_vector[at] = Vector {
            x: self.light_vector[at].x / 2,
            y: self.light_vector[at].y / 2,
            z: (self.light_vector[at].z - (1 << 12)) / 2,
        };
    }

    /// `BEGIN_VTXS`: the polygon attributes apply, and a new list of the given type starts.
    fn begin_vtxs(&mut self, param: u32) {
        // A clipped strip leaves its last two vertices behind; drop them if the game did not use
        // them.
        if self.vertex_count < 3 + i32::from(self.polygon_type & 1) {
            self.vertex_count_in = self.vertex_count_in.wrapping_sub(self.vertex_count as u16);
        }
        self.process_vertices();
        self.polygon_type = (param & 3) as u8;
        self.vertex_count = 0;
        self.clockwise = false;

        self.enabled_lights = (self.polygon_attr & 0xF) as u8;
        self.saved_polygon.mode = ((self.polygon_attr & 0x30) >> 4) as u8;
        self.render_back = self.polygon_attr & (1 << 6) != 0;
        self.render_front = self.polygon_attr & (1 << 7) != 0;
        self.saved_polygon.trans_new_depth = self.polygon_attr & (1 << 11) != 0;
        self.saved_polygon.depth_test_equal = self.polygon_attr & (1 << 14) != 0;
        self.saved_polygon.fog = self.polygon_attr & (1 << 15) != 0;
        self.saved_polygon.alpha = (((self.polygon_attr & 0x001F_0000) >> 16) * 2) as u8;
        if self.saved_polygon.alpha > 0 {
            self.saved_polygon.alpha += 1;
        }
        self.saved_polygon.id = ((self.polygon_attr & 0x3F00_0000) >> 24) as u8;
    }

    /// `VIEWPORT`: where the next list's vertices land on screen.
    fn viewport(&mut self, param: u32) {
        let x = (param & 0xFF) & 0x1FF;
        let y = 191u32.wrapping_sub((param >> 24) & 0xFF) & 0xFF;
        let width = ((param >> 16) & 0xFF).wrapping_sub(x).wrapping_add(1) & 0x1FF;
        let height = 191u32
            .wrapping_sub((param >> 8) & 0xFF)
            .wrapping_sub(y)
            .wrapping_add(1)
            & 0xFF;
        self.viewport_next = [x as u16, y as u16, width as u16, height as u16];
    }

    /// `BOX_TEST`: whether any face of a box is in view, in `GXSTAT` bit 1.
    fn box_test(&mut self, params: &[u32]) {
        let mut coords = [
            low16(params[0]),
            high16(params[0]),
            low16(params[1]),
            high16(params[1]),
            low16(params[2]),
            high16(params[2]),
        ];
        // The last three are offsets from the first three.
        for i in 0..3 {
            coords[i + 3] = i32::from((coords[i + 3] as i16).wrapping_add(coords[i] as i16));
        }

        const INDICES: [usize; 24] = [
            0, 1, 2, 3, 1, 2, 0, 4, 2, 0, 1, 5, 3, 4, 2, 3, 1, 5, 0, 4, 5, 3, 4, 5,
        ];
        const FACES: [[usize; 4]; 6] = [
            [0, 1, 4, 2],
            [3, 5, 7, 6],
            [3, 5, 1, 0],
            [6, 7, 4, 2],
            [0, 3, 6, 2],
            [1, 5, 7, 4],
        ];

        let mut vertices = [Vertex::default(); 8];
        for (i, vertex) in vertices.iter_mut().enumerate() {
            let position = Vertex {
                x: coords[INDICES[i * 3]],
                y: coords[INDICES[i * 3 + 1]],
                z: coords[INDICES[i * 3 + 2]],
                w: 1 << 12,
                ..Vertex::default()
            };
            *vertex = position.mul(&self.clip);
        }

        self.test_queue = self.test_queue.wrapping_sub(3);
        if self.test_queue == 0 {
            self.gx_stat &= !1;
        }
        // Any face in view sets the result bit; none of them clears it.
        for face in FACES {
            let face = face.map(|i| vertices[i]);
            let mut clipped = [Vertex::default(); 10];
            if Self::clip_polygon(&face, &mut clipped, 4).1 > 0 {
                self.gx_stat |= 1 << 1;
                return;
            }
        }
        self.gx_stat &= !(1 << 1);
    }

    /// `POS_TEST`: the clip-space position of a vertex, in `POS_RESULT`.
    fn pos_test(&mut self, params: &[u32]) {
        self.saved_vertex.x = low16(params[0]);
        self.saved_vertex.y = high16(params[0]);
        self.saved_vertex.z = low16(params[1]);
        self.saved_vertex.w = 1 << 12;
        let vertex = self.saved_vertex.mul(&self.clip);
        self.pos_result = [vertex.x, vertex.y, vertex.z, vertex.w];

        self.test_queue = self.test_queue.wrapping_sub(2);
        if self.test_queue == 0 {
            self.gx_stat &= !1;
        }
    }

    /// `VEC_TEST`: a direction through the directional matrix, in `VEC_RESULT`.
    fn vec_test(&mut self, param: u32) {
        let vector = Vector {
            x: i32::from(left_aligned(param & 0x3FF)) >> 3,
            y: i32::from(left_aligned((param >> 10) & 0x3FF)) >> 3,
            z: i32::from(left_aligned((param >> 20) & 0x3FF)) >> 3,
        };
        let vector = vector.mul(&self.direction);
        for (i, component) in [vector.x, vector.y, vector.z].into_iter().enumerate() {
            self.vec_result[i] = (component.wrapping_shl(3) as i16) >> 3;
        }

        self.test_queue = self.test_queue.wrapping_sub(1);
        if self.test_queue == 0 {
            self.gx_stat &= !1;
        }
    }

    /// Adds the saved vertex to the frame, transformed and ready for the polygon it belongs to.
    fn add_vertex(&mut self) {
        // A frame with more than 6,144 vertices loses the extras, as hardware does.
        if self.vertex_count_in as usize >= VERTICES {
            return;
        }
        let at = self.vertex_count_in as usize;
        self.vertices_in[at] = self.saved_vertex;
        self.vertices_in[at].w = 1 << 12;

        // Texture coordinates from the texture matrix: the raw pair is the matrix's translation.
        if self.texture_coord_mode == 3 {
            let mut matrix = self.texture;
            matrix.data[12] = i32::from(self.s) << 12;
            matrix.data[13] = i32::from(self.t) << 12;
            let vertex = self.vertices_in[at].mul(&matrix);
            self.vertices_in[at].s = (vertex.x >> 12) as i16;
            self.vertices_in[at].t = (vertex.y >> 12) as i16;
        }

        self.vertices_in[at] = self.vertices_in[at].mul(&self.clip);
        self.vertex_count_in += 1;
        self.vertex_count += 1;

        // A list turns into polygons as it fills: triangles, quads, or strips of either.
        let ready = match self.polygon_type {
            0 => self.vertex_count % 3 == 0,
            1 => self.vertex_count % 4 == 0,
            2 => self.vertex_count >= 3,
            _ => self.vertex_count >= 4 && self.vertex_count % 2 == 0,
        };
        if ready {
            self.add_polygon();
        }
    }

    /// Takes the last three or four vertices as a polygon, clips it and keeps it if it survives.
    fn add_polygon(&mut self) {
        if self.polygon_count_in as usize >= POLYGONS {
            return;
        }
        let size = 3 + usize::from(self.polygon_type & 1);
        self.saved_polygon.size = size as u8;
        self.saved_polygon.vertices = self.vertex_count_in - size as u16;
        let start = self.saved_polygon.vertices as usize;

        // Read the polygon back out of the vertex list; a quad-as-strip's second triangle has its
        // last two vertices the other way round.
        let mut unclipped = [Vertex::default(); 4];
        unclipped[..size].copy_from_slice(&self.vertices_in[start..start + size]);
        if self.polygon_type == 3 {
            unclipped.swap(2, 3);
        }

        // The winding decides whether the polygon faces the viewer. The cross product's terms are
        // shifted down until they fit in 32 bits, as hardware does.
        let x1 = i64::from(unclipped[1].x) - i64::from(unclipped[0].x);
        let y1 = i64::from(unclipped[1].y) - i64::from(unclipped[0].y);
        let w1 = i64::from(unclipped[1].w) - i64::from(unclipped[0].w);
        let x2 = i64::from(unclipped[2].x) - i64::from(unclipped[0].x);
        let y2 = i64::from(unclipped[2].y) - i64::from(unclipped[0].y);
        let w2 = i64::from(unclipped[2].w) - i64::from(unclipped[0].w);
        let (mut xc, mut yc, mut wc) = (y1 * w2 - w1 * y2, w1 * x2 - x1 * w2, x1 * y2 - y1 * x2);
        while xc != i64::from(xc as i32) || yc != i64::from(yc as i32) || wc != i64::from(wc as i32)
        {
            xc >>= 4;
            yc >>= 4;
            wc >>= 4;
        }
        let mut dot = xc * i64::from(unclipped[0].x)
            + yc * i64::from(unclipped[0].y)
            + wc * i64::from(unclipped[0].w);
        self.saved_polygon.clockwise = dot < 0;
        if self.polygon_type == 2 {
            // A strip's winding alternates, so every other triangle is turned around. The
            // parity lives in `clockwise`; `saved_polygon.clockwise` stays the raw winding
            // the rasterizer needs for its edge walk.
            if self.clockwise {
                dot = -dot;
            }
            self.clockwise = !self.clockwise;
        }

        // A polygon that faces away from the viewer, or whose face the game does not draw, loses
        // its vertices again. Clipping leaves the count in the polygon itself.
        let cull = (!self.render_front && dot > 0) || (!self.render_back && dot < 0);
        let mut clipped = [Vertex::default(); 10];
        let clip = if cull {
            false
        } else {
            let (clip, clipped_size) =
                Self::clip_polygon(&unclipped[..size], &mut clipped, self.saved_polygon.size);
            self.saved_polygon.size = clipped_size;
            clip
        };

        if cull || self.saved_polygon.size == 0 {
            match self.polygon_type {
                0 | 1 => self.vertex_count_in -= size as u16,
                2 => {
                    // A strip loses one triangle but keeps the two vertices the next one starts
                    // from.
                    if self.vertex_count == 3 {
                        let at = self.vertex_count_in as usize;
                        self.vertices_in[at - 3] = self.vertices_in[at - 2];
                        self.vertices_in[at - 2] = self.vertices_in[at - 1];
                        self.vertex_count_in -= 1;
                        self.vertex_count -= 1;
                    } else if (self.vertex_count_in as usize) < VERTICES {
                        let at = self.vertex_count_in as usize;
                        self.vertices_in[at] = self.vertices_in[at - 1];
                        self.vertices_in[at - 1] = self.vertices_in[at - 2];
                        self.vertex_count_in += 1;
                        self.vertex_count = 2;
                    }
                }
                _ => {
                    if self.vertex_count == 4 {
                        // The first quad: drop its first two vertices and keep the rest.
                        let at = self.vertex_count_in as usize;
                        self.vertices_in[at - 4] = self.vertices_in[at - 2];
                        self.vertices_in[at - 3] = self.vertices_in[at - 1];
                        self.vertex_count_in -= 2;
                        self.vertex_count -= 2;
                    } else {
                        self.vertex_count = 2;
                    }
                }
            }
            return;
        }

        if clip {
            match self.polygon_type {
                0 | 1 => {
                    self.vertex_count_in -= size as u16;
                    for vertex in &clipped[..self.saved_polygon.size as usize] {
                        if self.vertex_count_in as usize >= VERTICES {
                            return;
                        }
                        self.vertices_in[self.vertex_count_in as usize] = *vertex;
                        self.vertex_count_in += 1;
                    }
                }
                2 => {
                    self.vertex_count_in -= if self.vertex_count == 3 { 3 } else { 1 };
                    self.saved_polygon.vertices = self.vertex_count_in;
                    for vertex in &clipped[..self.saved_polygon.size as usize] {
                        if self.vertex_count_in as usize >= VERTICES {
                            return;
                        }
                        self.vertices_in[self.vertex_count_in as usize] = *vertex;
                        self.vertex_count_in += 1;
                    }
                    for vertex in &unclipped[1..3] {
                        if self.vertex_count_in as usize >= VERTICES {
                            return;
                        }
                        self.vertices_in[self.vertex_count_in as usize] = *vertex;
                        self.vertex_count_in += 1;
                    }
                    self.vertex_count = 2;
                }
                _ => {
                    self.vertex_count_in -= if self.vertex_count == 4 { 4 } else { 2 };
                    self.saved_polygon.vertices = self.vertex_count_in;
                    for vertex in &clipped[..self.saved_polygon.size as usize] {
                        if self.vertex_count_in as usize >= VERTICES {
                            return;
                        }
                        self.vertices_in[self.vertex_count_in as usize] = *vertex;
                        self.vertex_count_in += 1;
                    }
                    for i in 0..2 {
                        if self.vertex_count_in as usize >= VERTICES {
                            return;
                        }
                        self.vertices_in[self.vertex_count_in as usize] = unclipped[3 - i];
                        self.vertex_count_in += 1;
                    }
                    self.vertex_count = 2;
                }
            }
        }

        let at = self.polygon_count_in as usize;
        self.polygons_in[at] = self.saved_polygon;
        self.polygons_in[at].crossed = self.polygon_type == 3 && !clip;
        // The palette address is a base index in 4-bit textures and a block index in 8-bit ones.
        self.polygons_in[at].palette_addr <<= if self.polygons_in[at].texture_fmt == 2 {
            3
        } else {
            4
        };
        self.polygon_count_in += 1;
    }

    /// Clips a polygon against the six view planes (`w ± x`, `w ± y`, `w ± z`). Returns whether
    /// anything was cut off, and how many vertices are left.
    fn clip_polygon(unclipped: &[Vertex], clipped: &mut [Vertex; 10], size: u8) -> (bool, u8) {
        let mut clip = false;
        let mut vertices = [Vertex::default(); 10];
        vertices[..size as usize].copy_from_slice(unclipped);
        let mut size = size;
        for plane in 0..6 {
            let old_size = size as usize;
            size = 0;
            for i in 0..old_size {
                let current = vertices[i];
                let previous = vertices[(i + old_size - 1) % old_size];
                let (current_value, previous_value) = match plane / 2 {
                    0 => (current.x, previous.x),
                    1 => (current.y, previous.y),
                    _ => (current.z, previous.z),
                };
                let (current_value, previous_value) = if plane % 2 == 1 {
                    (current_value.wrapping_neg(), previous_value.wrapping_neg())
                } else {
                    (current_value, previous_value)
                };
                if current_value >= current.w.wrapping_neg() {
                    if previous_value < previous.w.wrapping_neg() {
                        clipped[size as usize] =
                            Self::intersection(&current, &previous, current_value, previous_value);
                        size += 1;
                        clip = true;
                    }
                    clipped[size as usize] = current;
                    size += 1;
                } else if previous_value >= previous.w.wrapping_neg() {
                    clipped[size as usize] =
                        Self::intersection(&current, &previous, current_value, previous_value);
                    size += 1;
                    clip = true;
                }
            }
            vertices[..size as usize].copy_from_slice(&clipped[..size as usize]);
        }
        (clip, size)
    }

    /// Where the segment between two vertices crosses the plane their values were measured
    /// against: every component, texture coordinates and colour included, meets there.
    fn intersection(vtx1: &Vertex, vtx2: &Vertex, val1: i32, val2: i32) -> Vertex {
        // Both values are measured from the plane, so the crossing is where their weights cancel.
        let d1 = i64::from(val1) + i64::from(vtx1.w);
        let d2 = i64::from(val2) + i64::from(vtx2.w);
        if d2 == d1 {
            return *vtx1;
        }
        let lerp = |a: i64, b: i64| -> i64 { (d2 * a - d1 * b) / (d2 - d1) };
        let channel = |shift: u32| -> u8 {
            let a = i64::from((vtx1.color >> shift) & 0x3F);
            let b = i64::from((vtx2.color >> shift) & 0x3F);
            lerp(a, b) as u8
        };
        Vertex {
            x: lerp(i64::from(vtx1.x), i64::from(vtx2.x)) as i32,
            y: lerp(i64::from(vtx1.y), i64::from(vtx2.y)) as i32,
            z: lerp(i64::from(vtx1.z), i64::from(vtx2.z)) as i32,
            w: lerp(i64::from(vtx1.w), i64::from(vtx2.w)) as i32,
            s: lerp(i64::from(vtx1.s), i64::from(vtx2.s)) as i16,
            t: lerp(i64::from(vtx1.t), i64::from(vtx2.t)) as i16,
            // The polygon id lives in the colour's top bits and does not interpolate.
            color: (vtx1.color & 0xFC_0000)
                | (u32::from(channel(12)) << 12)
                | (u32::from(channel(6)) << 6)
                | u32::from(channel(0)),
        }
    }

    /// The state block's per-value widths: a matrix, a vertex, a polygon and a queued command.
    const MATRIX_LEN: usize = 64;
    const VERTEX_LEN: usize = 24;
    const POLYGON_LEN: usize = 31;
    const ENTRY_LEN: usize = 5;
    /// The matrices a state carries: clip, projection, position, direction and texture, with their
    /// stacks.
    const MATRIX_COUNT: usize = 71;
    /// Queued commands a state keeps: the FIFO's depth plus the four in its pipe.
    const FIFO_STORED: usize = 260;
    /// The scalars before and after the matrices, in `state`'s order.
    const HEAD_LEN: usize = 11;
    const TAIL_LEN: usize = 387;

    /// How many bytes [`ThreeD::state`] writes.
    pub const fn state_len() -> usize {
        Self::HEAD_LEN
            + Self::MATRIX_COUNT * Self::MATRIX_LEN
            + 2 * VERTICES * Self::VERTEX_LEN
            + 2 * POLYGONS * Self::POLYGON_LEN
            + Self::TAIL_LEN
            + 2
            + Self::FIFO_STORED * Self::ENTRY_LEN
    }

    /// The engine's state: the matrices and their stacks, both buffers of each list, the scalars
    /// and the queued commands.
    pub fn state(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.halted));
        out.push(self.pipe_size as u8);
        out.extend_from_slice(&self.test_queue.to_le_bytes());
        out.extend_from_slice(&self.matrix_queue.to_le_bytes());
        out.push(self.matrix_mode);

        let matrices = [
            self.clip,
            self.projection,
            self.projection_stack,
            self.coordinate,
            self.direction,
            self.texture,
        ];
        for matrix in matrices {
            for value in matrix.data {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for matrix in &self.coordinate_stack {
            for value in matrix.data {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for matrix in &self.direction_stack {
            for value in matrix.data {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for value in self.texture_stack.data {
            out.extend_from_slice(&value.to_le_bytes());
        }

        for vertex in self.vertices_in.iter().chain(self.vertices_out.iter()) {
            put_vertex(out, vertex);
        }
        for polygon in self.polygons_in.iter().chain(self.polygons_out.iter()) {
            put_polygon(out, polygon);
        }

        for value in [
            self.vertex_count_in,
            self.vertex_count_out,
            self.process_count,
            self.polygon_count_in,
            self.polygon_count_out,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        put_vertex(out, &self.saved_vertex);
        put_polygon(out, &self.saved_polygon);
        out.extend_from_slice(&self.s.to_le_bytes());
        out.extend_from_slice(&self.t.to_le_bytes());
        out.extend_from_slice(&self.vertex_count.to_le_bytes());
        out.push(u8::from(self.clockwise));
        out.push(self.polygon_type);
        out.push(self.texture_coord_mode);
        out.extend_from_slice(&self.polygon_attr.to_le_bytes());
        out.push(self.enabled_lights);
        out.push(u8::from(self.render_back));
        out.push(u8::from(self.render_front));
        for color in [
            self.diffuse_color,
            self.ambient_color,
            self.specular_color,
            self.emission_color,
        ] {
            out.extend_from_slice(&color.to_le_bytes());
        }
        out.push(u8::from(self.shininess_enabled));
        for vector in self.light_vector.iter().chain(self.half_vector.iter()) {
            for value in [vector.x, vector.y, vector.z] {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for color in self.light_color {
            out.extend_from_slice(&color.to_le_bytes());
        }
        out.extend_from_slice(&self.shininess);
        for value in self.viewport.iter().chain(self.viewport_next.iter()) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.gx_fifo.to_le_bytes());
        out.extend_from_slice(&self.gx_stat.to_le_bytes());
        for value in self.pos_result {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in self.vec_result {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.push(self.gx_fifo_count);

        // Queued commands: the count, then the queue itself in a fixed block, so a state is one
        // length whatever the queue holds.
        let queued = self.fifo.len().min(Self::FIFO_STORED);
        out.extend_from_slice(&(queued as u16).to_le_bytes());
        for entry in self.fifo.iter().take(queued) {
            out.push(entry.command);
            out.extend_from_slice(&entry.param.to_le_bytes());
        }
        for _ in queued..Self::FIFO_STORED {
            out.push(0);
            out.extend_from_slice(&[0; 4]);
        }
    }

    /// Reads back [`ThreeD::state`] from `blob`, and hands back where the next block starts.
    pub fn load_state(&mut self, blob: &[u8], at: usize) -> Option<usize> {
        let mut reader = Reader { bytes: blob, at };
        self.halted = reader.u8() != 0;
        self.pipe_size = u32::from(reader.u8());
        self.test_queue = reader.u32();
        self.matrix_queue = reader.u32();
        self.matrix_mode = reader.u8();

        self.clip = reader.matrix();
        self.projection = reader.matrix();
        self.projection_stack = reader.matrix();
        self.coordinate = reader.matrix();
        self.direction = reader.matrix();
        self.texture = reader.matrix();
        for index in 0..self.coordinate_stack.len() {
            self.coordinate_stack[index] = reader.matrix();
        }
        for index in 0..self.direction_stack.len() {
            self.direction_stack[index] = reader.matrix();
        }
        self.texture_stack = reader.matrix();

        for index in 0..VERTICES {
            self.vertices_in[index] = reader.vertex();
        }
        for index in 0..VERTICES {
            self.vertices_out[index] = reader.vertex();
        }
        for index in 0..POLYGONS {
            self.polygons_in[index] = reader.polygon();
        }
        for index in 0..POLYGONS {
            self.polygons_out[index] = reader.polygon();
        }

        self.vertex_count_in = reader.u16();
        self.vertex_count_out = reader.u16();
        self.process_count = reader.u16();
        self.polygon_count_in = reader.u16();
        self.polygon_count_out = reader.u16();
        self.saved_vertex = reader.vertex();
        self.saved_polygon = reader.polygon();
        self.s = reader.i16();
        self.t = reader.i16();
        self.vertex_count = reader.i32();
        self.clockwise = reader.u8() != 0;
        self.polygon_type = reader.u8();
        self.texture_coord_mode = reader.u8();
        self.polygon_attr = reader.u32();
        self.enabled_lights = reader.u8();
        self.render_back = reader.u8() != 0;
        self.render_front = reader.u8() != 0;
        self.diffuse_color = reader.u32();
        self.ambient_color = reader.u32();
        self.specular_color = reader.u32();
        self.emission_color = reader.u32();
        self.shininess_enabled = reader.u8() != 0;
        for vector in &mut self.light_vector {
            *vector = reader.vector();
        }
        for vector in &mut self.half_vector {
            *vector = reader.vector();
        }
        for color in &mut self.light_color {
            *color = reader.u32();
        }
        self.shininess
            .copy_from_slice(&blob[reader.at..reader.at + 128]);
        reader.at += 128;
        for value in &mut self.viewport {
            *value = reader.u16();
        }
        for value in &mut self.viewport_next {
            *value = reader.u16();
        }
        self.gx_fifo = reader.u32();
        self.gx_stat = reader.u32();
        for value in &mut self.pos_result {
            *value = reader.i32();
        }
        for value in &mut self.vec_result {
            *value = reader.i16();
        }
        self.gx_fifo_count = reader.u8();

        self.fifo.clear();
        let queued = reader.u16() as usize;
        for index in 0..Self::FIFO_STORED {
            let command = reader.u8();
            let param = reader.u32();
            if index < queued {
                self.fifo.push_back(Entry { command, param });
            }
        }
        self.poll_dirty = true;
        Some(reader.at)
    }
}

/// A vertex, as nine little-endian values.
fn put_vertex(out: &mut Vec<u8>, vertex: &Vertex) {
    for value in [vertex.x, vertex.y, vertex.z, vertex.w] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for value in [vertex.s, vertex.t] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&vertex.color.to_le_bytes());
}

/// A polygon, as its fields in a fixed order.
fn put_polygon(out: &mut Vec<u8>, polygon: &Polygon) {
    out.extend_from_slice(&polygon.texture_addr.to_le_bytes());
    out.extend_from_slice(&polygon.palette_addr.to_le_bytes());
    out.extend_from_slice(&polygon.size_s.to_le_bytes());
    out.extend_from_slice(&polygon.size_t.to_le_bytes());
    out.push(polygon.texture_fmt);
    for flag in [
        polygon.repeat_s,
        polygon.repeat_t,
        polygon.flip_s,
        polygon.flip_t,
        polygon.transparent0,
        polygon.w_buffer,
        polygon.crossed,
        polygon.clockwise,
        polygon.trans_new_depth,
        polygon.depth_test_equal,
        polygon.fog,
    ] {
        out.push(u8::from(flag));
    }
    out.extend_from_slice(&polygon.vertices.to_le_bytes());
    out.push(polygon.size);
    out.push(polygon.w_shift as u8);
    out.push(polygon.mode);
    out.push(polygon.alpha);
    out.push(polygon.id);
}

/// The state block's cursor.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> u8 {
        let value = self.bytes[self.at];
        self.at += 1;
        value
    }

    fn u16(&mut self) -> u16 {
        let value = u16::from_le_bytes([self.bytes[self.at], self.bytes[self.at + 1]]);
        self.at += 2;
        value
    }

    fn i16(&mut self) -> i16 {
        self.u16() as i16
    }

    fn u32(&mut self) -> u32 {
        let value = u32::from_le_bytes([
            self.bytes[self.at],
            self.bytes[self.at + 1],
            self.bytes[self.at + 2],
            self.bytes[self.at + 3],
        ]);
        self.at += 4;
        value
    }

    fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    fn matrix(&mut self) -> Matrix {
        let mut matrix = Matrix { data: [0; 16] };
        for value in &mut matrix.data {
            *value = self.i32();
        }
        matrix
    }

    fn vector(&mut self) -> Vector {
        Vector {
            x: self.i32(),
            y: self.i32(),
            z: self.i32(),
        }
    }

    fn vertex(&mut self) -> Vertex {
        Vertex {
            x: self.i32(),
            y: self.i32(),
            z: self.i32(),
            w: self.i32(),
            s: self.i16(),
            t: self.i16(),
            color: self.u32(),
        }
    }

    fn polygon(&mut self) -> Polygon {
        let mut polygon = Polygon {
            texture_addr: self.u32(),
            palette_addr: self.u32(),
            size_s: self.u16(),
            size_t: self.u16(),
            texture_fmt: self.u8(),
            ..Polygon::default()
        };
        let mut flags = [false; 11];
        for flag in &mut flags {
            *flag = self.u8() != 0;
        }
        polygon.repeat_s = flags[0];
        polygon.repeat_t = flags[1];
        polygon.flip_s = flags[2];
        polygon.flip_t = flags[3];
        polygon.transparent0 = flags[4];
        polygon.w_buffer = flags[5];
        polygon.crossed = flags[6];
        polygon.clockwise = flags[7];
        polygon.trans_new_depth = flags[8];
        polygon.depth_test_equal = flags[9];
        polygon.fog = flags[10];
        polygon.vertices = self.u16();
        polygon.size = self.u8();
        polygon.w_shift = self.u8() as i8;
        polygon.mode = self.u8();
        polygon.alpha = self.u8();
        polygon.id = self.u8();
        polygon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state is written and read back with the length the machine reserves for it.
    #[test]
    fn the_state_block_is_the_length_the_machine_reserves() {
        let mut block = Vec::new();
        ThreeD::new().state(&mut block);
        assert_eq!(block.len(), ThreeD::state_len());
    }

    #[test]
    fn a_state_comes_back_the_same() {
        let mut engine = ThreeD::new();
        // Put something in every part: a published frame and a command still queued.
        engine.write_direct(0x60, 0xBFFF_0000);
        engine.write_direct(0x40, 0);
        for _ in 0..3 {
            engine.write_direct(0x23, 0x0010_0010);
            engine.write_direct(0x23, 0x0000_0100);
        }
        engine.write_direct(0x50, 0);
        engine.pump();
        engine.swap_buffers();
        engine.write_direct(0x50, 0);
        engine.write_direct(0x60, 0);

        let mut before = Vec::new();
        engine.state(&mut before);
        let mut after = ThreeD::new();
        let used = after.load_state(&before, 0).unwrap();
        assert_eq!(used, ThreeD::state_len());
        let mut block = Vec::new();
        after.state(&mut block);
        assert_eq!(before, block);
        assert_eq!(after.polygons().len(), 1);
        assert_eq!(after.vertices().len(), 3);
    }

    /// A triangle through the default matrices lands in the middle of the viewport, and a
    /// `SWAP_BUFFERS` publishes it at the next V-Blank.
    #[test]
    fn a_triangle_is_projected_into_the_viewport() {
        let mut engine = ThreeD::new();
        engine.write_direct(0x60, 0xBFFF_0000);
        engine.write_direct(0x40, 0);
        for _ in 0..3 {
            engine.write_direct(0x23, 0x0010_0010);
            engine.write_direct(0x23, 0x0000_0100);
        }
        engine.write_direct(0x50, 0);
        engine.pump();
        // Nothing is published until V-Blank asks for it.
        assert!(engine.polygons().is_empty());
        engine.swap_buffers();

        assert_eq!(engine.polygons().len(), 1);
        assert_eq!(engine.vertices().len(), 3);
        let vertex = engine.vertices()[0];
        assert_eq!((vertex.x, vertex.y), (128, 95));
        assert_eq!(engine.polygons()[0].size, 3);
    }
}
