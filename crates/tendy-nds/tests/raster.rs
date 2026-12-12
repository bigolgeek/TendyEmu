//! The 3D rasterizer's contract (`05-ds.md` §6.1, S7 #241): a polygon list turned into pixels —
//! texture modulation, the depth test, translucent blending, fog, toon shading and edge marking.
//!
//! Every expected colour here is worked out by hand from the formulas in `raster.rs` and GBATEK's
//! *DS 3D Rendering*, never read back from a run: six bits a channel arrive from a five-bit palette
//! entry doubled and nudged up once, modulation is `((t+1)(c+1)-1)/64`, and a translucent pixel is
//! the base pulled towards the polygon colour by its alpha, `base + (poly-base)·a/63`.
//!
//! Polygon alpha is the geometry engine's six-bit form (GBATEK, *3D Polygon Attributes*: the
//! five-bit attribute doubled, plus one when not zero), so `0x3F` is opaque and `0` is wireframe.

use tendy_nds::gpu::{Polygon, Raster, Vertex, Vram};

/// Six bits a channel, in the colour the geometry engine publishes for white.
const WHITE: u32 = 0x3F | (0x3F << 6) | (0x3F << 12);
/// The alpha field of an opaque 3D pixel, and the mark the 2D engine reads as "3D".
const OPAQUE: u32 = 0x3F << 18;
const IS_3D: u32 = 1 << 26;
/// Opaque, in the six-bit polygon alpha the geometry engine publishes.
const OPAQUE_ALPHA: u8 = 0x3F;
/// The depth of a vertex on the projection's middle plane, `0x3FFF` shifted up nine bits.
const MID: i32 = 0x3FFF << 9;

/// Five bits a channel to six, the way the 3D engine does it: doubled, plus one when not zero.
fn rgba6(color: u16) -> u32 {
    let channel = |shift: u32| {
        let mut value = u32::from((color >> shift) & 0x1F) * 2;
        if value > 0 {
            value += 1;
        }
        value
    };
    (0x3F << 18) | (channel(10) << 12) | (channel(5) << 6) | channel(0)
}

/// A quad covering the whole screen at one depth and colour, wound the way a `BEGIN_VTXS` list is.
fn screen_quad(z: i32, color: u32, first: u16) -> (Polygon, Vec<Vertex>) {
    let corners = [(0, 0), (255, 0), (255, 191), (0, 191)];
    let vertices = corners
        .iter()
        .map(|&(x, y)| Vertex {
            x,
            y,
            z,
            w: 0x1000,
            s: 0,
            t: 0,
            color,
        })
        .collect();
    let mut polygon = solid(OPAQUE_ALPHA);
    polygon.vertices = first;
    polygon.size = 4;
    (polygon, vertices)
}

/// A polygon of solid colour, opaque unless `alpha` says otherwise.
fn solid(alpha: u8) -> Polygon {
    Polygon {
        alpha,
        vertices: 0,
        size: 4,
        size_s: 8,
        size_t: 8,
        ..Polygon::default()
    }
}

/// Draws a scene and hands back one line of it.
fn draw(polygons: &[Polygon], vertices: &[Vertex], vram: &Vram, line: usize) -> Vec<u32> {
    let mut raster = Raster::new();
    raster.draw_frame(polygons, vertices, vram);
    raster.line(line).to_vec()
}

/// A 256-colour texture at palette entry 5, modulated by a white vertex colour, keeps the palette
/// colour as it is: `((t+1)·(63+1)−1)/64` is `t` for every channel.
#[test]
fn a_textured_quad_shows_its_palette_colour() {
    let mut vram = Vram::new();
    vram.write_cnt(0, 0x83); // bank A: the 3D texture slots
    vram.write_cnt(4, 0x83); // bank E: the 3D palette slots
    // Palette entry 5 is pure blue and opaque (bit 15), and every texel of the 8×8 tile asks for
    // entry 5. The palette's alpha is the texel's, so an entry without bit 15 would modulate to a
    // fully transparent pixel and never reach the framebuffer.
    vram.bank_mut(4)[10] = 0x00;
    vram.bank_mut(4)[11] = 0xFC;
    vram.bank_mut(0)[..64].fill(5);

    let mut polygon = solid(OPAQUE_ALPHA);
    polygon.texture_fmt = 4;
    polygon.palette_addr = 0;
    let (_, vertices) = screen_quad(MID, WHITE, 0);

    let line = draw(&[polygon], &vertices, &vram, 96);
    assert_eq!(line[128], rgba6(0x7C00) | IS_3D);
}

/// A nearer polygon draws over a further one whatever order they arrive in: the depth buffer keeps
/// the smaller value.
#[test]
fn a_nearer_polygon_beats_a_further_one_whatever_the_draw_order() {
    let vram = Vram::new();
    let (mut far, far_vertices) = screen_quad(MID + 0x1000, WHITE, 0);
    far.palette_addr = 0;
    let (mut near, near_vertices) = screen_quad(MID - 0x1000, WHITE, 4);
    near.palette_addr = 0;
    let white = OPAQUE | WHITE | IS_3D;

    // The far one first: the near one then beats it.
    let line = draw(
        &[far, near],
        &[far_vertices.clone(), near_vertices.clone()].concat(),
        &vram,
        96,
    );
    assert_eq!(line[128], white);

    // The near one first: the far one is rejected, so the pixel is unchanged.
    let first = draw(
        &[near, far],
        &[near_vertices, far_vertices].concat(),
        &vram,
        96,
    );
    assert_eq!(first, line);
}

/// A polygon whose alpha is below full only blends over the pixel below, and the result is the base
/// pulled towards the polygon's colour by its alpha: `base + (poly−base)·a/63`.
#[test]
fn a_translucent_polygon_blends_over_the_opaque_one_below() {
    let vram = Vram::new();
    let (mut base, base_vertices) = screen_quad(MID + 0x1000, 0, 0);
    base.id = 0;
    let (mut over, over_vertices) = screen_quad(MID, WHITE, 4);
    over.alpha = 16;
    over.id = 1;

    // Alpha blending has to be on for the 3D alpha to reach the picture.
    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 1 << 3);
    raster.draw_frame(
        &[base, over],
        &[base_vertices, over_vertices].concat(),
        &vram,
    );
    // White at six-bit alpha 16 over black: each channel is `63·16/63` = 16, alpha stays opaque.
    let pixel = raster.line(96)[128];
    assert_eq!(pixel, IS_3D | OPAQUE | (16 << 12) | (16 << 6) | 16);
}

/// Fog at full density takes a far pixel all the way to the fog colour, and writes the fog flag
/// into the pixel's attributes.
#[test]
fn fog_takes_a_far_pixel_all_the_way_to_the_fog_colour() {
    let vram = Vram::new();
    let mut polygon = solid(OPAQUE_ALPHA);
    polygon.fog = true;
    let (_, vertices) = screen_quad(MID, WHITE, 0);

    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 1 << 7); // fog on
    raster.write_fog_color(0xFFFF_FFFF, (0x1F << 16) | 0x7FFF); // white
    for at in 0..32 {
        raster.write_fog_table(at, 127);
    }
    raster.draw_frame(&[polygon], &vertices, &vram);
    assert_eq!(raster.line(96)[128], rgba6(0x7FFF) | IS_3D);
}

/// Without a texture, toon shading takes the ramp entry the red channel's top bits pick, and the
/// alpha stays the polygon's.
#[test]
fn toon_shading_takes_its_colour_from_the_ramp() {
    let vram = Vram::new();
    let mut polygon = solid(OPAQUE_ALPHA);
    polygon.mode = 2;
    let (_, vertices) = screen_quad(MID, WHITE, 0);

    let mut raster = Raster::new();
    // White picks ramp entry 31, which is set to pure red.
    for at in 0..31 {
        raster.write_toon_table(at, 0xFFFF, 0);
    }
    raster.write_toon_table(31, 0xFFFF, 0x001F);
    raster.draw_frame(&[polygon], &vertices, &vram);
    assert_eq!(raster.line(96)[128], rgba6(0x001F) | IS_3D);
}

/// Two polygons that share a column mark the edge between them in the edge colour, when edge
/// marking is on and the nearer one's id differs from the further one's.
#[test]
fn an_edge_between_two_polygons_takes_the_edge_colour() {
    let vram = Vram::new();
    // Left and right halves, meeting at column 128, the right one nearer, with different ids.
    let half = |x0: i32, x1: i32, z: i32, id: u8, first: u16| {
        let mut polygon = solid(OPAQUE_ALPHA);
        polygon.id = id;
        polygon.vertices = first;
        polygon.size = 4;
        let corners = [(x0, 0), (x1, 0), (x1, 191), (x0, 191)];
        let vertices = corners
            .iter()
            .map(|&(x, y)| Vertex {
                x,
                y,
                z,
                w: 0x1000,
                s: 0,
                t: 0,
                color: WHITE,
            })
            .collect::<Vec<_>>();
        (polygon, vertices)
    };
    let (left, left_vertices) = half(0, 128, MID + 0x1000, 0, 0);
    let (right, right_vertices) = half(128, 255, MID, 1, 4);

    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 1 << 5); // edge marking on
    raster.write_edge_color(0, 0xFFFF, 0x03E0); // entry 0 is pure green
    raster.draw_frame(
        &[left, right],
        &[left_vertices, right_vertices].concat(),
        &vram,
    );
    // The nearer polygon's edge column is marked where the further polygon lies beneath it.
    let edge = rgba6((0x1F << 15) | 0x03E0) | IS_3D;
    assert_eq!(raster.line(96)[127], edge);
}

/// `DISP3DCNT` keeps only the bits the hardware has: the mask stops at bit 14, and the error bits
/// are cleared rather than stored.
#[test]
fn disp3dcnt_masks_what_it_stores() {
    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 0xFFFF);
    assert_eq!(raster.disp3d_cnt(), 0x4FFF);
}
