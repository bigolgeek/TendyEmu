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

/// A CPU store to a full GXFIFO freezes until the engine has removed entries. GBATEK, *DS 3D
/// Geometry Commands*: "If the FIFO is full, then a wait is generated until data is removed from
/// the FIFO, ie. the STR opcode gets freezed, during the wait, the bus cannot be used even by
/// DMA, interrupts, or by the NDS7 CPU." The engine is held on SWAP_BUFFERS here so the wait lasts
/// until V-Blank: the ARM9 and ARM7 stop, a pending V-Blank interrupt is not taken, and a V-Blank
/// DMA is held until the stall clears; then both run and the queued word enters the FIFO.
#[test]
fn the_cpu_stalls_when_the_geometry_fifo_is_full_until_it_drains() {
    const IO: u32 = 0x0400_0000;
    const FIFO: u32 = IO + 0x400;
    const SWAP: u32 = IO + 0x540;
    const DISPSTAT: u32 = IO + 0x004;
    const IME: u32 = IO + 0x208;
    const IE: u32 = IO + 0x210;
    const IF: u32 = IO + 0x214;
    const DMA_SRC: u32 = 0x0200_0200;
    const DMA_DST: u32 = common::SCRATCH + 4;

    let mut asm = common::ArmAsm::new();
    asm.word(0xE321_F013); // msr cpsr_c, #0x13: IRQ enabled
    asm.ldr_lit(12, FIFO);
    asm.ldr_lit(11, SWAP);
    asm.mov(0, 0);
    asm.str(0, 11, 0); // SWAP_BUFFERS: engine halts until V-Blank
    asm.ldr_lit(1, 0x41); // packed END_VTXS
    asm.ldr_lit(2, 260); // four PIPE entries + 256 FIFO entries
    asm.label("fill");
    asm.str(1, 12, 0);
    asm.subs(2, 2, 1);
    asm.bne("fill");
    asm.str(1, 12, 0); // one word past capacity: this store freezes
    asm.ldr_lit(3, common::SCRATCH);
    asm.ldr_lit(4, 0xCAFE);
    asm.str(4, 3, 0); // reached only after the stall releases
    asm.label("spin");
    asm.b("spin");
    let mut nds = Nds::new(common::image(&asm.finish(), &[common::SPIN])).unwrap();

    nds.bus().set_side(Side::Arm9);
    nds.bus().write32(DMA_SRC, 0x1122_3344);
    nds.bus().write32(DMA_DST, 0);
    nds.bus().write32(IO + 0xB0, DMA_SRC);
    nds.bus().write32(IO + 0xB4, DMA_DST);
    nds.bus().write32(
        IO + 0xB8,
        dma::ENABLE | (1 << dma::MODE_SHIFT) | dma::WORD_UNITS | dma::IRQ | 1,
    ); // V-Blank DMA, one word
    nds.bus().write16(DISPSTAT, 1 << 3);
    nds.bus().write16(IE, irq::VBLANK as u16);
    nds.bus().write16(IME, 1);

    let mut stalled = false;
    for _ in 0..2_000 {
        nds.debug_step();
        if nds.bus().gpu().geometry_stalled() {
            stalled = true;
            break;
        }
    }
    assert!(stalled, "the 261st store must wait for room in the FIFO");
    nds.bus().set_side(Side::Arm9);
    let full = nds.bus().read32(IO + 0x600);
    assert_eq!(full & (1 << 24), 1 << 24, "GXSTAT reports the full FIFO");
    let pc = nds.arm9().r[15];
    let arm9_steps = nds.arm9().instructions;
    let arm7_steps = nds.arm7().instructions;

    for _ in 0..20_000 {
        assert!(nds.bus().gxfifo_stalled());
        nds.debug_step();
        assert_eq!(
            nds.arm9().r[15],
            pc,
            "the ARM9 is frozen at the instruction after the STR"
        );
        assert_eq!(
            nds.arm9().instructions,
            arm9_steps,
            "no ARM9 instruction runs"
        );
        assert_eq!(
            nds.arm7().instructions,
            arm7_steps,
            "no ARM7 instruction runs"
        );
        assert_eq!(
            nds.bus().read32(common::SCRATCH),
            0,
            "the store after the stall waits"
        );
        assert_eq!(
            nds.bus().read32(DMA_DST),
            0,
            "DMA cannot use the frozen bus"
        );
        if nds.bus().irq_flags(Side::Arm9) & irq::VBLANK != 0 {
            break;
        }
    }
    assert_ne!(
        nds.bus().irq_flags(Side::Arm9) & irq::VBLANK,
        0,
        "V-Blank arrived while the FIFO wait held the machine"
    );
    assert!(
        nds.bus().gxfifo_stalled(),
        "the engine still owes the pending word room"
    );
    assert!(
        nds.bus().irq_pending(Side::Arm9),
        "the V-Blank interrupt is pending, held off while the FIFO wait freezes the CPU"
    );
    assert_eq!(
        nds.arm9().instructions,
        arm9_steps,
        "the interrupt was not taken"
    );
    assert_eq!(
        nds.bus().read32(DMA_DST),
        0,
        "the V-Blank DMA is still held"
    );

    let mut waited = 0;
    while nds.bus().gxfifo_stalled() {
        nds.debug_step();
        waited += 1;
        assert!(
            waited < 1_000,
            "the engine never made room for the frozen store"
        );
        assert_eq!(nds.arm9().r[15], pc);
        assert_eq!(nds.arm9().instructions, arm9_steps);
        assert_eq!(nds.bus().read32(common::SCRATCH), 0);
    }
    assert_eq!(
        nds.bus().read32(DMA_DST),
        0x1122_3344,
        "held DMA ran on release"
    );
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & irq::DMA0,
        irq::DMA0,
        "and raised its interrupt"
    );
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & irq::VBLANK,
        irq::VBLANK,
        "the CPU has still not stepped to take the pending interrupt"
    );
    assert!(
        nds.bus().irq_pending(Side::Arm9),
        "the interrupt stays pending through the release step: held, not lost"
    );
    assert_eq!(nds.arm9().instructions, arm9_steps);

    // Let the guest run on: drop the armed interrupt, then the frozen store's successor runs.
    nds.bus().set_side(Side::Arm9);
    nds.bus().write16(IE, 0);
    nds.bus().write16(IME, 0);
    nds.bus().write32(IF, irq::VBLANK);
    for _ in 0..32 {
        if nds.bus().read32(common::SCRATCH) == 0xCAFE {
            break;
        }
        nds.debug_step();
    }
    assert_eq!(nds.bus().read32(common::SCRATCH), 0xCAFE);
    nds.bus().set_side(Side::Arm9);
    let gxstat = nds.bus().read32(IO + 0x600);
    assert_eq!(gxstat & (1 << 24), 0, "the FIFO is no longer full");
    assert_eq!(gxstat & (1 << 26), 1 << 26, "the queue drained");
}

/// A geometry-FIFO DMA that overruns the FIFO (GBATEK, "GXFIFO Access via DMA": a packed FIFO
/// word can carry several commands) pauses mid-burst when no room is left, then advances as
/// queued commands finish, one documented command time per step. GBATEK, *DS 3D Geometry
/// Commands*: "All cycle timings are counted in 33.51MHz units" (doubled here for the 67.03MHz
/// ARM9); MTX_IDENTITY is listed at 19 clocks.
#[test]
fn a_geometry_fifo_dma_pauses_on_a_full_fifo_and_resumes_as_it_drains() {
    const IO: u32 = 0x0400_0000;
    const SRC: u32 = 0x0200_2000;
    const WORDS: u32 = 80;
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    nds.bus().set_side(Side::Arm9);
    // Put the FIFO's less-than-half-full request up, as after the first frame.
    nds.bus().write32(IO + 0x400, 0x41);
    nds.bus().write32(IO + 0x400, 0x41);
    nds.bus().gpu_mut().pump_3d();
    assert_ne!(nds.bus().read32(IO + 0x600) & (1 << 25), 0);

    for i in 0..WORDS {
        // Four packed MTX_IDENTITY commands (no parameters) per FIFO word.
        nds.bus().write32(SRC + i * 4, 0x1515_1515);
    }
    nds.bus().write32(IO + 0xD4, SRC);
    nds.bus().write32(IO + 0xD8, IO + 0x400);
    let cnt = dma::ENABLE
        | (7 << dma::MODE_SHIFT)
        | (2 << dma::DEST_SHIFT)
        | dma::WORD_UNITS
        | dma::IRQ
        | WORDS;
    nds.bus().write32(IO + 0xDC, cnt);

    assert_eq!(
        nds.bus().read32(IO + 0x600) & (1 << 24),
        1 << 24,
        "65 words of four entries fill the 256-entry FIFO"
    );
    assert!(
        nds.bus().gxfifo_stalled(),
        "the 112-word burst paused on the full FIFO"
    );
    assert_eq!(nds.bus().read32(IO + 0xDC) & dma::ENABLE, dma::ENABLE);
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3),
        0,
        "the channel has not finished"
    );
    let pc = nds.arm9().r[15];
    let arm9_steps = nds.arm9().instructions;
    let arm7_steps = nds.arm7().instructions;

    // One command step is not enough room for the four-entry word, so the stall holds.
    nds.debug_step();
    assert!(nds.bus().gxfifo_stalled());
    assert_eq!(nds.arm9().r[15], pc);
    assert_eq!(nds.arm9().instructions, arm9_steps);
    assert_eq!(nds.arm7().instructions, arm7_steps);

    let mut steps = 1;
    while nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3) == 0 && steps < 10_000 {
        nds.debug_step();
        steps += 1;
        if nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3) == 0 {
            assert_eq!(
                nds.arm9().instructions,
                arm9_steps,
                "CPU frozen while draining"
            );
            assert_eq!(
                nds.arm7().instructions,
                arm7_steps,
                "ARM7 frozen while draining"
            );
        }
    }
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & (irq::DMA0 << 3),
        irq::DMA0 << 3,
        "the DMA finished once the engine drained enough"
    );
    assert!(
        steps > 1,
        "the paused burst needed emulated time to make room"
    );
    assert_eq!(nds.bus().read32(IO + 0xDC) & dma::ENABLE, 0);
}

const IO_PAGE: u32 = 0x0400_0000;
const GXFIFO_REG: u32 = IO_PAGE + 0x400;
const GXSTAT_REG: u32 = IO_PAGE + 0x600;

fn arm9_read32(nds: &mut Nds, address: u32) -> u32 {
    nds.bus().set_side(Side::Arm9);
    nds.bus().read32(address)
}

fn arm9_write32(nds: &mut Nds, address: u32, value: u32) {
    nds.bus().set_side(Side::Arm9);
    nds.bus().write32(address, value);
}

/// `GXSTAT`'s FIFO entry count, bits 16-24 (0..=256).
fn fifo_count(nds: &mut Nds) -> u32 {
    (arm9_read32(nds, GXSTAT_REG) >> 16) & 0x1FF
}

/// A three-entry `MTX_TRANS` at the front, packed `END_VTXS` entries behind it, and an
/// `MTX_LOAD_4x4` command word `0x41414116` (0x16 packed ahead of three END_VTXS) followed by
/// 15 of its 16 parameters. The 16th parameter word `0x1000` also carries those three trailing
/// END_VTXS, so it needs four entries and does not fit in the full FIFO: `write_geometry`
/// holds it as pending geometry.
fn stall_on_the_last_parameter_word(nds: &mut Nds) {
    // MTX_TRANS takes three entries: the first stall step pops them and still leaves no room.
    arm9_write32(nds, GXFIFO_REG, 0x1C);
    for _ in 0..3 {
        arm9_write32(nds, GXFIFO_REG, 0);
    }
    // Fill to 241 counted entries so the 15 readable parameters reach 256 (full, bit 24).
    while fifo_count(nds) < 241 {
        let left = 241 - fifo_count(nds);
        let word = match left {
            1 => 0x41,
            2 => 0x4141,
            3 => 0x0041_4141,
            _ => 0x4141_4141,
        };
        arm9_write32(nds, GXFIFO_REG, word);
    }
    // MTX_LOAD_4x4 with three END_VTXS packed behind its command byte.
    arm9_write32(nds, GXFIFO_REG, 0x4141_4116);
    // Identity scaled by two: CLIPMTX_RESULT word 0 becomes 0x2000 instead of 0x1000.
    for value in [0x2000, 0, 0, 0, 0, 0x2000, 0, 0, 0, 0, 0x2000, 0, 0, 0, 0] {
        arm9_write32(nds, GXFIFO_REG, value);
    }
    assert_eq!(fifo_count(nds), 256, "the 15 parameters fill the FIFO");
    assert_eq!(
        arm9_read32(nds, GXSTAT_REG) & (1 << 24),
        1 << 24,
        "GXSTAT reports full"
    );
    assert!(!nds.bus().gxfifo_stalled());
    // The 16th parameter plus the three END_VTXS behind the command byte: four entries.
    arm9_write32(nds, GXFIFO_REG, 0x1000);
    assert!(
        nds.bus().gxfifo_stalled(),
        "a four-entry parameter word does not fit in a full FIFO"
    );
    assert_eq!(
        fifo_count(nds),
        256,
        "the held word has not entered the FIFO"
    );
}

#[test]
fn loading_a_clean_state_over_a_stalled_machine_drops_the_held_word() {
    const FIFO: u32 = IO_PAGE + 0x400;
    const SWAP: u32 = IO_PAGE + 0x540;

    let mut asm = common::ArmAsm::new();
    asm.ldr_lit(12, FIFO);
    asm.ldr_lit(11, SWAP);
    asm.mov(0, 0);
    asm.str(0, 11, 0); // SWAP_BUFFERS: the engine halts until V-Blank
    asm.ldr_lit(1, 0x41); // packed END_VTXS: one entry each
    asm.ldr_lit(2, 260); // four PIPE entries + 256 FIFO entries
    asm.label("fill");
    asm.str(1, 12, 0);
    asm.subs(2, 2, 1);
    asm.bne("fill");
    asm.ldr_lit(5, 0x1111_1111); // four packed MTX_PUSH: four entries
    asm.str(5, 12, 0); // one word past capacity: held in the GPU
    asm.ldr_lit(3, common::SCRATCH);
    asm.ldr_lit(4, 0xCAFE);
    asm.str(4, 3, 0); // reached only if the loaded machine runs on
    asm.label("spin");
    asm.b("spin");
    let mut nds = Nds::new(common::image(&asm.finish(), &[common::SPIN])).unwrap();

    let clean_gxstat = arm9_read32(&mut nds, GXSTAT_REG);
    assert_eq!((clean_gxstat >> 16) & 0x1FF, 0);
    assert_ne!(clean_gxstat & (1 << 26), 0, "the clean FIFO is empty");
    let clean = nds.save_state();

    let mut stalled = false;
    for _ in 0..2_000 {
        nds.debug_step();
        if nds.bus().gpu().geometry_stalled() {
            stalled = true;
            break;
        }
    }
    assert!(stalled, "the 261st store must wait for room in the FIFO");
    let stalled_gxstat = arm9_read32(&mut nds, GXSTAT_REG);
    assert_eq!((stalled_gxstat >> 16) & 0x1FF, 256, "the FIFO is full");
    assert_eq!(stalled_gxstat & (1 << 24), 1 << 24);
    assert_eq!(
        stalled_gxstat & (1 << 14),
        0,
        "the held MTX_PUSH word has not entered the FIFO"
    );
    assert_eq!(arm9_read32(&mut nds, common::SCRATCH), 0);

    // Load the clean state back into the same machine: the held word is transient and must be
    // dropped, not committed into the restored empty FIFO.
    nds.load_state(&clean).unwrap();
    assert!(!nds.bus().gxfifo_stalled(), "the load clears the stall");
    assert!(!nds.bus().gpu().geometry_stalled());
    assert_eq!(arm9_read32(&mut nds, GXSTAT_REG), clean_gxstat);
    nds.debug_step();
    assert_eq!(
        arm9_read32(&mut nds, GXSTAT_REG),
        clean_gxstat,
        "one step neither drains nor commits the previous machine's geometry"
    );
    assert_eq!(arm9_read32(&mut nds, common::SCRATCH), 0);
    assert!(!nds.bus().gxfifo_stalled());
}

#[test]
fn loading_a_clean_state_drops_a_paused_geometry_dma() {
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    let clean_gxstat = arm9_read32(&mut nds, GXSTAT_REG);
    let clean = nds.save_state();

    // Put the FIFO's less-than-half-full request up, as after the first frame.
    for _ in 0..2 {
        arm9_write32(&mut nds, GXFIFO_REG, 0x41);
    }
    nds.bus().set_side(Side::Arm9);
    nds.bus().gpu_mut().pump_3d();
    assert_ne!(arm9_read32(&mut nds, GXSTAT_REG) & (1 << 25), 0);

    // 80 packed words of four END_VTXS entries each overrun the 256-entry FIFO, so the burst
    // pauses once the FIFO has no room.
    for index in 0..80u32 {
        arm9_write32(&mut nds, 0x0200_2000 + index * 4, 0x4141_4141);
    }
    arm9_write32(&mut nds, IO_PAGE + 0xD4, 0x0200_2000);
    arm9_write32(&mut nds, IO_PAGE + 0xD8, GXFIFO_REG);
    arm9_write32(
        &mut nds,
        IO_PAGE + 0xDC,
        dma::ENABLE
            | (7 << dma::MODE_SHIFT)
            | (2 << dma::DEST_SHIFT)
            | dma::WORD_UNITS
            | dma::IRQ
            | 80,
    );
    assert_eq!(
        fifo_count(&mut nds),
        256,
        "65 words of four entries fill the FIFO"
    );
    assert!(
        nds.bus().gxfifo_stalled(),
        "the paused DMA burst stalls the CPU side"
    );

    nds.load_state(&clean).unwrap();
    assert!(
        !nds.bus().gxfifo_stalled(),
        "the load drops the paused channel and its stall"
    );
    assert!(!nds.bus().gpu().geometry_stalled());
    assert_eq!(arm9_read32(&mut nds, GXSTAT_REG), clean_gxstat);
    nds.debug_step();
    assert_eq!(
        arm9_read32(&mut nds, GXSTAT_REG),
        clean_gxstat,
        "the first step after load transfers nothing"
    );
    assert!(!nds.bus().gxfifo_stalled());
}

#[test]
fn a_held_parameter_word_drains_with_gxstat_live_while_the_stall_holds() {
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    stall_on_the_last_parameter_word(&mut nds);
    // Interrupt mode 1 (half-full).
    arm9_write32(&mut nds, GXSTAT_REG, 1 << 30);
    arm9_write32(&mut nds, IO_PAGE + 0x210, irq::GEOMETRY); // IE
    nds.bus().set_side(Side::Arm9);
    nds.bus().write16(IO_PAGE + 0x208, 1); // IME
    // A V-Blank DMA channel, triggered while the stall holds: it must wait, not run.
    arm9_write32(&mut nds, 0x0200_0300, 0xDEAD_BEEF);
    arm9_write32(&mut nds, IO_PAGE + 0xB0, 0x0200_0300);
    arm9_write32(&mut nds, IO_PAGE + 0xB4, common::SCRATCH + 8);
    arm9_write32(
        &mut nds,
        IO_PAGE + 0xB8,
        dma::ENABLE | (1 << dma::MODE_SHIFT) | dma::WORD_UNITS | dma::IRQ | 1,
    );
    nds.bus().set_side(Side::Arm9);
    nds.bus().trigger_dma(Side::Arm9, 1);
    assert_eq!(
        arm9_read32(&mut nds, common::SCRATCH + 8),
        0,
        "the timing trigger is deferred while stalled"
    );

    // Step 1: the front MTX_TRANS (three entries) runs; the held word still does not fit.
    nds.debug_step();
    assert!(
        nds.bus().gxfifo_stalled(),
        "the held four-entry word still waits"
    );
    let gxstat = arm9_read32(&mut nds, GXSTAT_REG);
    assert_eq!(
        (gxstat >> 16) & 0x1FF,
        254,
        "GXSTAT count refreshes on a stalled step"
    );
    assert_eq!(
        gxstat & (1 << 24),
        0,
        "the full flag clears as entries drain"
    );
    assert_eq!(gxstat & (1 << 26), 0, "the FIFO is not empty");
    assert_eq!(gxstat & (1 << 27), 1 << 27, "commands are executing");
    assert_eq!(gxstat & (1 << 25), 0, "still at or above half full");
    assert_eq!(nds.bus().irq_flags(Side::Arm9) & irq::GEOMETRY, 0);
    assert!(!nds.bus().irq_pending(Side::Arm9));
    assert_eq!(arm9_read32(&mut nds, common::SCRATCH + 8), 0);
    assert_eq!(
        arm9_read32(&mut nds, IO_PAGE + 0xB8) & dma::ENABLE,
        dma::ENABLE,
        "the channel stays armed while stalled"
    );

    // Step 2: one END_VTXS frees the fourth slot; the held parameter commits and the stall
    // releases, flushing the deferred V-Blank trigger.
    nds.debug_step();
    assert!(
        !nds.bus().gxfifo_stalled(),
        "the held parameter word went in"
    );
    assert_eq!(
        fifo_count(&mut nds),
        256,
        "it refilled the FIFO to 256 entries"
    );
    assert_eq!(
        arm9_read32(&mut nds, common::SCRATCH + 8),
        0xDEAD_BEEF,
        "the deferred DMA ran when the stall released"
    );
    assert_eq!(
        nds.bus().irq_flags(Side::Arm9) & irq::DMA0,
        irq::DMA0,
        "the deferred channel raised its interrupt"
    );

    // Step 3: the normal poll pumps the rest; the completed matrix changes CLIPMTX_RESULT and
    // the empty FIFO raises the mode-1 half-full request.
    nds.debug_step();
    let gxstat = arm9_read32(&mut nds, GXSTAT_REG);
    assert_eq!(gxstat & (1 << 26), 1 << 26, "drained to empty");
    assert_eq!((gxstat >> 16) & 0x1FF, 0);
    assert_eq!(gxstat & (1 << 25), 1 << 25, "empty is under half full");
    assert_eq!(
        arm9_read32(&mut nds, IO_PAGE + 0x640),
        0x2000,
        "MTX_LOAD_4x4 ran with all 16 parameters"
    );
    assert_ne!(
        nds.bus().irq_flags(Side::Arm9) & irq::GEOMETRY,
        0,
        "the half-full condition raises the geometry interrupt"
    );
    assert!(nds.bus().irq_pending(Side::Arm9));
}

#[test]
fn a_state_saved_during_a_fifo_stall_resumes_the_parameterised_command() {
    let mut nds = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    stall_on_the_last_parameter_word(&mut nds);
    arm9_write32(&mut nds, GXSTAT_REG, 1 << 30);
    // Arm and trigger a V-Blank DMA channel while the stall holds, so its deferred flag is set
    // on this machine when the state is saved.
    arm9_write32(&mut nds, 0x0200_0300, 0xDEAD_BEEF);
    arm9_write32(&mut nds, IO_PAGE + 0xB0, 0x0200_0300);
    arm9_write32(&mut nds, IO_PAGE + 0xB4, common::SCRATCH + 8);
    arm9_write32(
        &mut nds,
        IO_PAGE + 0xB8,
        dma::ENABLE | (1 << dma::MODE_SHIFT) | dma::WORD_UNITS | dma::IRQ | 1,
    );
    nds.bus().set_side(Side::Arm9);
    nds.bus().trigger_dma(Side::Arm9, 1);
    assert_eq!(arm9_read32(&mut nds, common::SCRATCH + 8), 0);
    let saved = nds.save_state();

    // Loading the same state back into the same stalled machine drops the held parameter word
    // and the deferred trigger instead of committing or firing them into the restored queue.
    nds.load_state(&saved).unwrap();
    assert!(
        !nds.bus().gxfifo_stalled(),
        "the held word was dropped on load"
    );
    assert_eq!(fifo_count(&mut nds), 256, "the saved FIFO is intact");
    assert_eq!(
        arm9_read32(&mut nds, IO_PAGE + 0xB8) & dma::ENABLE,
        dma::ENABLE,
        "the saved channel is still armed"
    );

    // Write the parameter word the stall was holding again: it waits until an entry frees.
    arm9_write32(&mut nds, GXFIFO_REG, 0x1000);
    assert!(nds.bus().gxfifo_stalled());
    nds.debug_step(); // MTX_TRANS (three entries): count 254, still no room for four
    assert!(nds.bus().gxfifo_stalled());
    assert_eq!(fifo_count(&mut nds), 254);
    nds.debug_step(); // one END_VTXS frees the slot; the word commits, the stall releases
    assert!(!nds.bus().gxfifo_stalled());
    assert_eq!(
        arm9_read32(&mut nds, common::SCRATCH + 8),
        0,
        "the previous machine's deferred trigger was dropped by the load"
    );
    assert_eq!(nds.bus().irq_flags(Side::Arm9) & irq::DMA0, 0);
    nds.debug_step(); // the normal poll finishes the queue
    assert_eq!(arm9_read32(&mut nds, IO_PAGE + 0x640), 0x2000);
    assert_eq!(
        arm9_read32(&mut nds, GXSTAT_REG) & (1 << 26),
        1 << 26,
        "the restored FIFO drained"
    );

    // A fresh machine loads the same mid-stall state: the saved 15 parameter entries are
    // intact, the dropped 16th is simply missing until written, and the command then completes.
    let mut fresh = Nds::new(common::image(&[common::SPIN], &[common::SPIN])).unwrap();
    fresh.load_state(&saved).unwrap();
    assert!(!fresh.bus().gxfifo_stalled());
    assert_eq!(fifo_count(&mut fresh), 256);
    fresh.debug_step();
    assert!(!fresh.bus().gxfifo_stalled());
    assert_eq!(
        arm9_read32(&mut fresh, IO_PAGE + 0x640),
        0x1000,
        "the incomplete command did not run"
    );
    arm9_write32(&mut fresh, GXFIFO_REG, 0x1000);
    fresh.debug_step();
    assert_eq!(
        arm9_read32(&mut fresh, IO_PAGE + 0x640),
        0x2000,
        "the saved parameters completed the matrix command"
    );
    assert_eq!(
        arm9_read32(&mut fresh, GXSTAT_REG) & (1 << 26),
        1 << 26,
        "the fresh machine's FIFO drained"
    );
}

#[test]
fn mtx_mult_and_trans_add_thirty_cycles_in_simultaneous_mode() {
    // GBATEK, DS 3D Geometry Commands: "In MTX_MODE=2 (Simultanous Set), MTX_MULT/TRANS
    // take additional 30 cycles." Costs are 33.51MHz cycles, doubled for the ARM9.
    for (op, params, base) in [
        (0x18u8, 16usize, 35u32),
        (0x19, 12, 31),
        (0x1A, 9, 28),
        (0x1C, 3, 22),
    ] {
        let mut engine = ThreeD::new();
        command(&mut engine, 0x10, 2); // MTX_MODE=2
        for _ in 0..params {
            engine.write_direct(op, 0);
        }
        assert_eq!(
            engine.run_timed(),
            Some((base + 30) * 2),
            "command {op:#x} in MTX_MODE=2"
        );

        let mut engine = ThreeD::new();
        command(&mut engine, 0x10, 1); // another mode: no extra cycles
        for _ in 0..params {
            engine.write_direct(op, 0);
        }
        assert_eq!(
            engine.run_timed(),
            Some(base * 2),
            "command {op:#x} outside MTX_MODE=2"
        );
    }

    // NORMAL is tabulated as 9 cycles; the 9..12 light-count range is documented as not
    // modelled (the base 9 is used).
    let mut engine = ThreeD::new();
    engine.write_direct(0x21, 0);
    assert_eq!(engine.run_timed(), Some(18));
}
