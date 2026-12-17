//! The geometry engine's contract (`05-ds.md` §6.1, S6 #240): the matrix stacks, the clip
//! transform, near-plane clipping, one light's diffuse term, `BOX_TEST`, `SWAP_BUFFERS`, the RAM
//! limits and the FIFO's half-empty interrupt.
//!
//! Every expected number here is worked out by hand from GBATEK's *DS 3D Geometry Engine* and the
//! formulas in `three_d.rs`, not read back from a run: a viewport point is
//! `(x + w) × width / 2w + left` with the projection's 1.12 fixed point divided out, and the light
//! term is `(diffuse × light × level) >> 18` with the level clamped to 0–4096.

mod common;

use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;
use tendy_nds::dma;
use tendy_nds::gpu::ThreeD;
use tendy_nds::irq;

/// Queues a command with its single parameter (or none) and runs the queue.
fn command(engine: &mut ThreeD, command: u8, param: u32) {
    engine.write_direct(command, param);
    engine.pump();
}

/// Queues a command's parameters and runs the queue once they are all in.
fn commands(engine: &mut ThreeD, command: u8, params: &[u32]) {
    for &param in params {
        engine.write_direct(command, param);
    }
    engine.pump();
}

/// A `VTX_16`: x and y in the first word, z in the second.
fn vertex(engine: &mut ThreeD, x: i32, y: i32, z: i32) {
    engine.write_direct(0x23, (x as u32 & 0xFFFF) | ((y as u32 & 0xFFFF) << 16));
    engine.write_direct(0x23, z as u32 & 0xFFFF);
}

/// One of the engine's 32-bit registers, read a byte at a time.
fn register(engine: &ThreeD, offset: usize) -> u32 {
    (0..4).fold(0, |value, i| {
        value | (u32::from(engine.read_byte(offset + i).unwrap()) << (8 * i))
    })
}

/// `GXSTAT` at `$04000600`.
fn gx_stat(engine: &ThreeD) -> u32 {
    register(engine, 0x600)
}

/// The identity projection scaled by two in x, as `MTX_LOAD_4x4` takes it.
const WIDE: [u32; 16] = [
    0x2000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0, 0x1000,
];

/// `POLYGON_ATTR`: draw both faces, with light 0 on.
const LIT: u32 = 0xC1;
/// `POLYGON_ATTR`: draw both faces, no lights.
const UNLIT: u32 = 0xC0;

/// `MTX_MULT_4x4` multiplies the projection, `MTX_PUSH` saves it and `MTX_POP` brings it back: the
/// clip matrix (`CLIPMTX_RESULT`) follows each one.
#[test]
fn the_projection_stack_multiplies_pushes_and_pops() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x10, 0); // MTX_MODE: projection
    command(&mut engine, 0x15, 0); // MTX_IDENTITY
    commands(&mut engine, 0x18, &WIDE); // MTX_MULT_4x4

    // The clip matrix is the coordinate matrix (identity) through the projection.
    assert_eq!(register(&engine, 0x640), 0x2000);
    assert_eq!(register(&engine, 0x640 + 5 * 4), 0x1000);

    command(&mut engine, 0x11, 0); // MTX_PUSH
    assert_eq!(gx_stat(&engine) & (1 << 13), 1 << 13);
    commands(&mut engine, 0x18, &WIDE);
    assert_eq!(register(&engine, 0x640), 0x4000); // 2 × 2 in x
    command(&mut engine, 0x12, 1); // MTX_POP 1
    assert_eq!(register(&engine, 0x640), 0x2000); // and back, clip matrix refreshed
    assert_eq!(gx_stat(&engine) & (1 << 13), 0);
}

/// `MTX_STORE` and `MTX_RESTORE` keep the position matrix in one of the stack's slots.
#[test]
fn a_position_matrix_can_be_stored_and_restored() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x10, 1); // MTX_MODE: position
    command(&mut engine, 0x15, 0); // MTX_IDENTITY
    commands(&mut engine, 0x1C, &[0x0800, 0x0400, 0x0200]); // MTX_TRANS
    command(&mut engine, 0x13, 3); // MTX_STORE 3
    command(&mut engine, 0x15, 0); // identity again: the clip matrix loses the translation
    assert_eq!(register(&engine, 0x640 + 12 * 4), 0);

    command(&mut engine, 0x14, 3); // MTX_RESTORE 3
    assert_eq!(register(&engine, 0x640 + 12 * 4), 0x0800);
    assert_eq!(register(&engine, 0x640 + 13 * 4), 0x0400);
    assert_eq!(register(&engine, 0x640 + 14 * 4), 0x0200);
}

/// The position stack's pointer is `GXSTAT` bits 8–12; the 31st push and any pop past the bottom
/// set the error bit.
#[test]
fn the_position_stack_reports_an_overflow_and_an_underflow() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x10, 1); // MTX_MODE: position
    for _ in 0..30 {
        command(&mut engine, 0x11, 0); // MTX_PUSH
    }
    assert_eq!((gx_stat(&engine) >> 8) & 0x1F, 30);
    assert_eq!(gx_stat(&engine) & (1 << 15), 0);

    command(&mut engine, 0x11, 0); // the last slot exists, but pushing it still overflows
    assert_eq!((gx_stat(&engine) >> 8) & 0x1F, 31);
    assert_eq!(gx_stat(&engine) & (1 << 15), 1 << 15);
    command(&mut engine, 0x11, 0); // no slot left: the pointer stays and the error holds
    assert_eq!((gx_stat(&engine) >> 8) & 0x1F, 31);
    assert_eq!(gx_stat(&engine) & (1 << 15), 1 << 15);

    engine.write_gx_stat(1 << 15); // write bit 15 to clear the error
    assert_eq!(gx_stat(&engine) & (1 << 15), 0);

    command(&mut engine, 0x12, 4); // MTX_POP 4
    assert_eq!((gx_stat(&engine) >> 8) & 0x1F, 27);
    command(&mut engine, 0x12, 60); // a signed six-bit field: 60 is −4, an overflow past the top
    assert_eq!((gx_stat(&engine) >> 8) & 0x1F, 27);
    assert_eq!(gx_stat(&engine) & (1 << 15), 1 << 15);

    engine.write_gx_stat(1 << 15);
    command(&mut engine, 0x12, 40); // an underflow: the pointer goes below zero and wraps
    assert_eq!((gx_stat(&engine) >> 8) & 0x1F, 27);
    assert_eq!(gx_stat(&engine) & (1 << 15), 1 << 15);
}

/// Three commands with no parameters packed into one FIFO word run in order.
#[test]
fn packed_commands_run_from_one_word() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x10, 0); // projection
    engine.write_fifo(0x0041_1115); // MTX_IDENTITY, MTX_PUSH, END_VTXS
    engine.pump();
    assert_eq!(register(&engine, 0x640), 0x1000);
    assert_eq!(gx_stat(&engine) & (1 << 13), 1 << 13);
}

/// `END_VTXS` has no parameters (GBATEK, *DS 3D Geometry Commands*: `4000504h 41h - 1 END_VTXS`).
/// Packed into one FIFO word before another command, it must not swallow that command as its
/// parameter: a swallowed `MTX_PUSH` leaves the projection stack bit clear, and a swallowed
/// `SWAP_BUFFERS` or a swallowed vertex parameter desyncs the whole queue.
#[test]
fn end_vtxs_takes_no_parameter_in_a_packed_fifo_word() {
    let mut engine = ThreeD::new();
    engine.write_fifo(0x0000_1141); // END_VTXS, then MTX_PUSH
    engine.pump();
    assert_eq!(gx_stat(&engine) & (1 << 13), 1 << 13);
}

/// A triangle through a projection that doubles x lands on hand-computed viewport points, and only
/// `SWAP_BUFFERS` publishes it.
#[test]
fn a_hand_built_triangle_lands_on_its_viewport_points() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x10, 0); // projection
    commands(&mut engine, 0x16, &WIDE); // MTX_LOAD_4x4
    command(&mut engine, 0x29, UNLIT);
    command(&mut engine, 0x40, 0); // BEGIN_VTXS: triangles
    for (x, y) in [(0x0400, 0x0200), (0x0000, 0x0200), (0x0400, 0x0000)] {
        vertex(&mut engine, x, y, 0);
    }
    engine.pump();
    assert!(engine.polygons().is_empty()); // nothing is published before V-Blank

    command(&mut engine, 0x50, 0); // SWAP_BUFFERS: the frame waits for V-Blank
    assert!(engine.polygons().is_empty());
    engine.swap_buffers();
    assert_eq!(engine.polygons().len(), 1);
    assert_eq!(engine.polygons()[0].size, 3);
    assert_eq!(engine.polygons()[0].vertices, 0);
    assert_eq!(engine.vertices().len(), 3);

    // (0x400, 0x200) is (1.0, 0.5): x = (2048 + 4096) × 256 / 8192 = 192,
    // y = (−512 + 4096) × 192 / 8192 = 84. Depth 0 is the middle of the range, 0x3FFF << 9.
    let points: Vec<(i32, i32)> = engine.vertices().iter().map(|v| (v.x, v.y)).collect();
    assert_eq!(points, [(192, 84), (128, 84), (192, 96)]);
    assert!(engine.vertices().iter().all(|v| v.z == 0x3FFF << 9));
    assert!(engine.vertices().iter().all(|v| v.w == 0x1000));
}

/// A triangle strip stores every second triangle wound the other way round. The engine keeps a
/// parity bit to turn the culling dot product around, and leaves the raw winding untouched for
/// the rasterizer's edge walk. If the parity lands in the winding instead, the rasterizer treats
/// the strip's steep edges as crossed and collapses their span to one pixel: seams between the
/// triangles, and one face of the strip culled away.
#[test]
fn a_triangle_strip_keeps_both_triangles_whole() {
    use tendy_nds::gpu::{Raster, Vram};
    // Four strip vertices on screen at (40,18), (200,30), (30,150) and (220,156): the shared
    // edge B-C falls 120 rows while spreading 170 columns, so it is x-major.
    let corners = [(-1408, 3328), (1152, 2816), (-1568, -2304), (1472, -2560)];
    let strip = |attr: u32| {
        let mut engine = ThreeD::new();
        command(&mut engine, 0x10, 0);
        commands(&mut engine, 0x16, &WIDE);
        command(&mut engine, 0x29, attr);
        command(&mut engine, 0x40, 2); // BEGIN_VTXS: triangle strip
        for (x, y) in corners {
            vertex(&mut engine, x, y, 0);
        }
        engine.pump();
        command(&mut engine, 0x50, 0);
        engine.swap_buffers();
        engine
    };

    // Both faces drawn: the strip fills row 100 from edge to edge with no hole along B-C.
    let engine = strip(UNLIT);
    assert_eq!(engine.polygons().len(), 2);
    let mut raster = Raster::new();
    raster.draw_frame(engine.polygons(), engine.vertices(), &Vram::new());
    let line = raster.line(100);
    let is_3d = |x: usize| line[x] & (1 << 26) != 0;
    let first = (0..256).find(|&x| is_3d(x)).expect("strip on row 100");
    let last = (0..256).rfind(|&x| is_3d(x)).unwrap();
    let holes = (first..=last).filter(|&x| !is_3d(x)).count();
    assert_eq!(
        holes, 0,
        "gap between the strip's triangles: {first}..{last}"
    );

    // Back faces only: both strip triangles wind the same way once the parity is applied, so
    // both survive the cull.
    let engine = strip(0x40);
    assert_eq!(engine.polygons().len(), 2, "both strip triangles face back");
}

/// A triangle whose last vertex is behind the near plane comes out as a quad, with the two new
/// vertices on `z = −w` at the points the edge crosses.
#[test]
fn the_near_plane_clips_a_triangle_into_a_quad() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x29, UNLIT);
    command(&mut engine, 0x40, 0);
    for (x, y, z) in [(-1024, -1024, 0), (1024, -1024, 0), (0, 1024, -8192)] {
        vertex(&mut engine, x, y, z);
    }
    engine.pump();
    command(&mut engine, 0x50, 0);
    engine.swap_buffers();

    assert_eq!(engine.polygons().len(), 1);
    assert_eq!(engine.polygons()[0].size, 4);
    assert_eq!(engine.polygons()[0].vertices, 0);

    // The edges to the vertex behind the plane cross z = −4096 halfway:
    // (−1024,−1024) → (0,1024) at (−512,0), and (1024,−1024) → (0,1024) at (512,0).
    let points: Vec<(i32, i32)> = engine.vertices().iter().map(|v| (v.x, v.y)).collect();
    assert_eq!(points, [(112, 96), (96, 120), (160, 120), (144, 96)]);
    assert_eq!(engine.vertices()[0].z, -512); // z = −w: −4096 × 2^14 / 4096 + 0x3FFF = −1, << 9
    assert_eq!(engine.vertices()[3].z, -512);
    assert_eq!(engine.vertices()[1].z, 0x3FFF << 9);
}

/// One light on a normal facing it: the diffuse term alone, worked out from GBATEK's formula.
#[test]
fn one_light_sets_the_diffuse_term() {
    let mut engine = ThreeD::new();
    // Diffuse (15,31,0) in RGB5 becomes 31/63/0 in the engine's RGB6; ambient, specular and
    // emission are zero.
    command(&mut engine, 0x30, 0x03EF); // DIF_AMB
    command(&mut engine, 0x31, 0); // SPE_EMI
    command(&mut engine, 0x32, 0x1FF); // LIGHT_VECTOR 0: +x (4088 in 1.12)
    command(&mut engine, 0x33, 31); // LIGHT_COLOR 0: red
    command(&mut engine, 0x29, LIT); // light 0 on
    command(&mut engine, 0x40, 0);
    command(&mut engine, 0x21, 0x201); // NORMAL: −x (−4088)
    for _ in 0..3 {
        vertex(&mut engine, 0, 0, 0);
    }
    engine.pump();
    command(&mut engine, 0x50, 0);
    engine.swap_buffers();

    // level = −((4088 × −4088) >> 12) = 4081;
    // r = (31 × 63 × 4081) >> 18 = 30, g and b are zero.
    assert_eq!(engine.vertices()[0].color, 30);

    // With the light mask empty the vertex keeps its emission colour, which is zero.
    command(&mut engine, 0x29, UNLIT);
    command(&mut engine, 0x40, 0);
    command(&mut engine, 0x21, 0x201);
    for _ in 0..3 {
        vertex(&mut engine, 0, 0, 0);
    }
    engine.pump();
    command(&mut engine, 0x50, 0);
    engine.swap_buffers();
    assert_eq!(engine.vertices()[0].color, 0);
}

/// `BOX_TEST` answers in `GXSTAT` bit 1: a unit cube straddling the origin is in view, the same
/// cube moved past `x = w` is not.
#[test]
fn box_test_reports_whether_the_box_is_in_view() {
    let mut engine = ThreeD::new();
    // x/y/z from −4096, each offset by 8192: a cube from −1 to 1, every corner on or inside the
    // view volume's planes.
    commands(&mut engine, 0x70, &[0xF000_F000, 0x2000_F000, 0x2000_2000]);
    assert_eq!(gx_stat(&engine) & (1 << 1), 1 << 1);

    // The same cube at x = 2…3: every corner fails x ≤ w, so no face survives.
    commands(&mut engine, 0x70, &[0xF000_2000, 0x1000_F000, 0x2000_2000]);
    assert_eq!(gx_stat(&engine) & (1 << 1), 0);
}

/// `SWAP_BUFFERS` publishes the frame being built; the next list fills a new one.
#[test]
fn swap_buffers_publishes_each_frame() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x29, UNLIT);
    command(&mut engine, 0x40, 0);
    for _ in 0..3 {
        vertex(&mut engine, 0, 0, 0);
    }
    engine.pump();
    assert!(engine.polygons().is_empty());
    command(&mut engine, 0x50, 0);
    engine.swap_buffers();
    assert_eq!(engine.polygons().len(), 1);
    assert_eq!(engine.vertices().len(), 3);

    command(&mut engine, 0x40, 0);
    for _ in 0..6 {
        vertex(&mut engine, 0, 0, 0);
    }
    engine.pump();
    command(&mut engine, 0x50, 0);
    assert_eq!(engine.polygons().len(), 1); // still the published frame
    engine.swap_buffers();
    assert_eq!(engine.polygons().len(), 2);
    assert_eq!(engine.vertices().len(), 6);
}

/// A triangle strip past the RAM limits: 6,145 vertices asked for, 6,144 taken, 2,048 polygons
/// kept.
#[test]
fn the_polygon_and_vertex_ram_stop_at_their_limits() {
    let mut engine = ThreeD::new();
    command(&mut engine, 0x29, UNLIT);
    command(&mut engine, 0x40, 2); // BEGIN_VTXS: triangle strip
    for _ in 0..6145 {
        engine.write_direct(0x23, 0);
        engine.write_direct(0x23, 0);
    }
    engine.pump();

    // RAM_COUNT: vertices in the frame being built, then polygons.
    assert_eq!(register(&engine, 0x604), (6144 << 16) | 2048);
    command(&mut engine, 0x50, 0);
    engine.swap_buffers();
    assert_eq!(engine.polygons().len(), 2048);
    assert_eq!(engine.vertices().len(), 6144);
    assert!(engine.polygons().iter().all(|polygon| polygon.size == 3));
}

/// The geometry interrupt (IRQ 21) in mode 1: it holds while the FIFO has half-full or more, and
/// fires when a batch drains it under that mark.
#[test]
fn the_fifo_interrupt_fires_when_the_queue_drops_below_half() {
    let mut engine = ThreeD::new();
    engine.write_gx_stat(1 << 30); // IRQ when the FIFO is less than half full
    for _ in 0..200 {
        engine.write_fifo(0x41); // END_VTXS: a packed command with no parameters
    }
    assert_eq!(gx_stat(&engine) & (1 << 25), 0); // 200 entries: past the half-full mark
    assert!(!engine.irq());

    let request = engine.pump();
    assert_eq!(gx_stat(&engine) & (1 << 25), 1 << 25);
    assert!(request.dma);
    assert!(request.irq);
    assert!(engine.irq());
}

/// `GXSTAT`'s interrupt is a level, not an event (GBATEK, "DS 3D Status": "the IRQ flag (IF.Bit21)
/// is set while and as long as the IRQ condition is true (and attempts to acknowledge the IRQ by
/// writing to IF.Bit21 have no effect)"). The SDK's submit routine acknowledges `IF` after the
/// queue has drained, and the request must still be there on the next instruction while the
/// condition holds. Losing it leaves a title in its submit loop forever.
#[test]
fn the_geometry_irq_is_requested_again_after_an_acknowledge_while_the_condition_holds() {
    const IO: u32 = 0x0400_0000;
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    nds.bus().set_side(Side::Arm9); // the bus writes to the current side's page: IF is per-CPU
    nds.bus().write32(IO + 0x600, 1 << 30); // IRQ while the FIFO is less than half full
    for _ in 0..200 {
        nds.bus().write32(IO + 0x400, 0x41); // packed END_VTXS: enough entries for a batch
    }
    nds.debug_step();
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & irq::GEOMETRY,
        irq::GEOMETRY
    );
    nds.bus().set_side(Side::Arm9);
    nds.bus().write32(IO + 0x214, irq::GEOMETRY); // acknowledge IF
    assert_eq!(nds.bus().irq_flags(Side::Arm9) & irq::GEOMETRY, 0);
    nds.debug_step();
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & irq::GEOMETRY,
        irq::GEOMETRY
    );
}

/// A DMA channel in geometry-FIFO mode (`mode 7`): `GXSTAT` bit 25 is a request, not an event, so
/// a channel enabled while the FIFO has room moves at once and finishes with its interrupt. The
/// FRAMEWORK's submit loop relies on it: it queues a block to the FIFO and waits for DMA3's IRQ.
#[test]
fn a_geometry_fifo_dma_starts_when_the_fifo_has_room() {
    const IO: u32 = 0x0400_0000;
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    nds.bus().set_side(Side::Arm9);
    // One word to the FIFO, pumped, so the FIFO's "less than half full" request is up as it is
    // after the first frame.
    nds.bus().write32(IO + 0x400, 0x41);
    nds.bus().write32(IO + 0x400, 0x41);
    nds.bus().gpu_mut().pump_3d();
    assert_ne!(nds.bus().read32(IO + 0x600) & (1 << 25), 0);
    for i in 0..4 {
        nds.bus().write32(0x0200_0000 + i * 4, 0x41); // packed END_VTXS
    }
    nds.bus().write32(IO + 0xD4, 0x0200_0000); // DMA3SAD
    nds.bus().write32(IO + 0xD8, IO + 0x400); // DMA3DAD: the geometry FIFO
    let cnt = dma::ENABLE
        | (7 << dma::MODE_SHIFT)
        | (2 << dma::DEST_SHIFT)
        | dma::WORD_UNITS
        | dma::IRQ
        | 4;
    nds.bus().write32(IO + 0xDC, cnt);
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3),
        irq::DMA0 << 3,
        "the channel finished and asked for its interrupt"
    );
    assert_eq!(
        nds.bus().read32(IO + 0xDC) & dma::ENABLE,
        0,
        "and cleared its enable bit"
    );
}

/// One geometry-FIFO request moves 112 words, no more: the rest stays in the channel (enable still
/// set, no interrupt) until the FIFO asks again as it drains.
#[test]
fn a_geometry_fifo_dma_moves_112_words_per_request() {
    const IO: u32 = 0x0400_0000;
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    nds.bus().set_side(Side::Arm9);
    nds.bus().write32(IO + 0x400, 0x41);
    nds.bus().write32(IO + 0x400, 0x41);
    nds.bus().gpu_mut().pump_3d();
    for i in 0..300 {
        nds.bus().write32(0x0200_0000 + i * 4, 0x41);
    }
    nds.bus().write32(IO + 0xD4, 0x0200_0000);
    nds.bus().write32(IO + 0xD8, IO + 0x400);
    let cnt = dma::ENABLE
        | (7 << dma::MODE_SHIFT)
        | (2 << dma::DEST_SHIFT)
        | dma::WORD_UNITS
        | dma::IRQ
        | 300;
    nds.bus().write32(IO + 0xDC, cnt);
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3),
        0,
        "300 words are more than one request carries"
    );
    assert_eq!(
        nds.bus().read32(IO + 0xDC) & dma::ENABLE,
        dma::ENABLE,
        "the channel keeps its remaining words"
    );

    // The FIFO drains as the machine runs; once under half full the channel is asked again and
    // the trailing words go too.
    for _ in 0..64 {
        nds.debug_step();
    }
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3),
        irq::DMA0 << 3,
        "the remaining words finished"
    );
    assert_eq!(nds.bus().read32(IO + 0xDC) & dma::ENABLE, 0);
}

/// The machine's per-instruction geometry poll is skipped while the flag is clean; writes that
/// can change the queue or `GXSTAT` arm it, and a held IRQ level keeps it armed.
#[test]
fn the_poll_flag_is_armed_by_changes_and_held_by_the_irq_level() {
    let mut engine = ThreeD::new();
    assert!(engine.needs_poll(), "a fresh engine is polled once");
    engine.polled();
    assert!(!engine.needs_poll(), "an idle engine is not polled again");

    engine.write_gx_stat(1 << 30);
    assert!(engine.needs_poll(), "a GXSTAT write arms the poll");
    engine.polled();
    assert!(
        !engine.needs_poll(),
        "mode 1 with the FIFO full has no condition to hold the poll"
    );

    engine.write_direct(0x10, 0);
    assert!(engine.needs_poll(), "a queued command arms the poll");
    engine.pump();
    assert!(engine.irq(), "the empty FIFO is half-full under mode 1");
    engine.polled();
    assert!(
        engine.needs_poll(),
        "the IRQ level keeps the poll armed for the next instruction"
    );

    engine.write_gx_stat(0);
    engine.polled();
    assert!(
        !engine.needs_poll(),
        "clearing the IRQ mode lets the poll settle"
    );
}
