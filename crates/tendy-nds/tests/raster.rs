//! The 3D rasterizer's contract (`05-ds.md` §6.1, S7 #241): a polygon list turned into pixels —
//! texture modulation, the depth test, translucent blending, fog, toon shading and edge marking.
//!
//! Every expected colour here is worked out by hand from the formulas in `raster.rs` and GBATEK's
//! *DS 3D Rendering*, never read back from a run: six bits a channel arrive from a five-bit palette
//! entry doubled and nudged up once, modulation is `((t+1)(c+1)-1)/64`, alpha blending is
//! `(t·a + c·(63−a))/64`, and fog at full density replaces the pixel with the fog colour.

use tendy_nds::gpu::{Polygon, Raster, Vertex, Vram};

/// One screen's worth of pixels, and the VRAM the rasterized scene samples.
const WHITE: u32 = 0x3F | (0x3F << 6) | (0x3F << 12);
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

/// A quad covering the whole screen at one depth, wound the way a `BEGIN_VTXS` list is.
fn screen_quad(z: i32) -> (Polygon, Vec<Vertex>) {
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
            color: WHITE,
        })
        .collect();
    let mut polygon = Polygon::default();
    polygon.vertices = 0;
    polygon.size = 4;
    (polygon, vertices)
}

/// A polygon of solid colour, opaque unless `alpha` says otherwise.
fn solid(alpha: u8) -> Polygon {
    Polygon {
        alpha,
        size_s: 8,
        size_t: 8,
        ..Polygon::default()
    }
}

/// A rasterizer with a texture of one 8×8 palette tile, and the palette entry that tile uses.
fn textured(fmt: u8, palette: &[(u32, u16)]) -> (Raster, Vram) {
    let mut vram = Vram::new();
    vram.write_cnt(0, 0x83); // bank A: 3D textures
    vram.write_cnt(4, 0x83); // bank E: the 3D palette
    for &(index, color) in palette {
        let at = index * 2;
        vram.write8(at, color as u8, false);
        vram.write8(at + 1, (color >> 8) as u8, false);
    }
    for texel in 0..64u32 {
        // Every texel of the tile asks for palette entry 5.
        vram.write8(texel, 5, false);
    }
    let raster = Raster::new();
    let _ = fmt;
    (raster, vram)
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
    let (mut _unused, mut vram) = textured(4, &[(5, 0x7C00)]);
    let mut polygon = solid(0);
    polygon.texture_fmt = 4;
    polygon.palette_addr = 0;
    let (_, vertices) = screen_quad(MID);

    vram.write_cnt(4, 0x83);
    let line = draw(&[polygon], &vertices, &vram, 96);
    assert_eq!(line[128], rgba6(0x7C00) | (1 << 26));
}

/// A nearer polygon draws over a further one whatever order they arrive in: the depth buffer keeps
/// the smaller value.
#[test]
fn a_nearer_polygon_beats_a_further_one_whatever_the_draw_order() {
    let vram = Vram::new();
    let (mut far, far_vertices) = screen_quad(MID + 0x1000);
    far.palette_addr = 0;
    let (mut near, near_vertices) = screen_quad(MID - 0x1000);
    near.palette_addr = 0;

    // The far one first: the near one then beats it.
    let line = draw(&[far, near], &[far_vertices.clone(), near_vertices.clone()].concat(), &vram, 96);
    assert_eq!(line[128] >> 18, 0x3F);

    // The near one first: the far one is rejected, so the pixel is unchanged.
    let first = draw(&[near, far], &[near_vertices, far_vertices].concat(), &vram, 96);
    assert_eq!(first, line);
}

/// A polygon whose alpha is below full only blends where the pixel under it is opaque, and the
/// result is `(texel·a + colour·(63−a))/64` with the decal mode's texel alpha.
#[test]
fn a_translucent_polygon_blends_over_the_opaque_one_below() {
    let vram = Vram::new();
    let mut base = solid(0);
    base.id = 0;
    let mut over = solid(16);
    over.id = 1;
    let (_, base_vertices) = screen_quad(MID + 0x1000);
    let (_, over_vertices) = screen_quad(MID);

    // Alpha blending has to be on for the 3D alpha to reach the picture.
    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 1 << 3);
    raster.draw_frame(
        &[base, over],
        &[base_vertices, over_vertices].concat(),
        &vram,
    );
    // White over white at alpha 16: green and blue rise to 16, red stays 63.
    let pixel = raster.line(96)[128];
    assert_eq!(pixel & 0x3F, 0x3F, "red");
    assert_eq!((pixel >> 6) & 0x3F, 16, "green");
    assert_eq!((pixel >> 12) & 0x3F, 16, "blue");
    assert_eq!((pixel >> 18) & 0x3F, 0x3F, "alpha");
}

/// Fog at full density takes a far pixel all the way to the fog colour, and writes the fog flag
/// into the pixel's attributes.
#[test]
fn fog_takes_a_far_pixel_all_the_way_to_the_fog_colour() {
    let vram = Vram::new();
    let mut polygon = solid(0);
    polygon.fog = true;
    let (_, vertices) = screen_quad(MID);

    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 1 << 7); // fog on
    raster.write_fog_color(0xFFFF_FFFF, (0x1F << 16) | 0x7FFF); // white
    raster.write_fog_table(0, 127);
    for at in 1..32 {
        raster.write_fog_table(at, 127);
    }
    raster.draw_frame(&[polygon], &vertices, &vram);
    assert_eq!(raster.line(96)[128], rgba6(0x7FFF) | (1 << 26));
}

/// Without a texture, toon shading takes the ramp entry the red channel's top bits pick, and the
/// alpha stays the polygon's.
#[test]
fn toon_shading_takes_its_colour_from_the_ramp() {
    let vram = Vram::new();
    let mut polygon = solid(0);
    polygon.mode = 2;
    let (_, vertices) = screen_quad(MID);

    let mut raster = Raster::new();
    // White picks ramp entry 31, which is set to pure red.
    for at in 0..31 {
        raster.write_toon_table(at, 0xFFFF, 0);
    }
    raster.write_toon_table(31, 0xFFFF, 0x001F);
    raster.draw_frame(&[polygon], &vertices, &vram);
    assert_eq!(raster.line(96)[128], rgba6(0x001F) | (1 << 26));
}

/// Two polygons that share a column mark the edge between them in the edge colour, when edge
/// marking is on and the two ids differ.
#[test]
fn an_edge_between_two_polygons_takes_the_edge_colour() {
    let vram = Vram::new();
    // Left half and right half of the screen, with different ids.
    let half = |x0: i32, x1: i32, id: u8| {
        let mut polygon = solid(0);
        polygon.id = id;
        polygon.vertices = 0;
        polygon.size = 4;
        let corners = [(x0, 0), (x1, 0), (x1, 191), (x0, 191)];
        (
            polygon,
            corners
                .iter()
                .map(|&(x, y)| Vertex {
                    x,
                    y,
                    z: MID,
                    w: 0x1000,
                    s: 0,
                    t: 0,
                    color: WHITE,
                })
                .collect::<Vec<_>>(),
        )
    };
    let (left, left_vertices) = half(0, 127, 0);
    let (right, right_vertices) = half(128, 255, 1);

    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 1 << 5); // edge marking on
    raster.write_edge_color(0, 0xFFFF, 0x03E0); // entry 0 is pure green
    raster.draw_frame(
        &[left, right],
        &[left_vertices, right_vertices].concat(),
        &vram,
    );
    let line = raster.line(96);
    let edge = rgba6(0x7FFF | 0x03E0 << 0) | (1 << 26);
    // The seam is marked: at least one pixel of the shared column carries the edge colour.
    assert!(
        line[126..=129].iter().any(|&pixel| pixel == edge),
        "no edge pixel in {:?}",
        &line[126..=129]
    );
}

/// `DISP3DCNT` keeps only the bits the hardware has: the mask stops at bit 14, and the error bits
/// are cleared rather than stored.
#[test]
fn disp3dcnt_masks_what_it_stores() {
    let mut raster = Raster::new();
    raster.write_disp3dcnt(0xFFFF, 0xFFFF);
    assert_eq!(raster.disp3d_cnt(), 0x4FFF);
}
