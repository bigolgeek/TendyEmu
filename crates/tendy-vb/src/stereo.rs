//! Stereo presentation (`02-virtual-boy.md` §5): the VIP's two finished eye buffers composed into
//! the one frame the front end draws.
//!
//! The core never composes while it emulates. The VIP hands out the left and right pictures as
//! their LED brightness, one byte per pixel, and this module turns that pair into RGBA when the
//! front end asks for a frame; the frame pins hash the pair itself, so a change of presentation
//! never moves one.
//!
//! | setting | picture | pixels |
//! |---|---|---|
//! | anaglyph (the default) | red channel left eye, green and blue right eye | 384×224 |
//! | side by side | left eye then right eye | 768×224 |
//! | left eye / right eye | one eye, full brightness | 384×224 |
//!
//! A single eye, and each half of the side-by-side pair, shows the eye's brightness on all three
//! channels: the native buffer is already the panel's luminance, so the only mode that splits the
//! channels between the eyes is the anaglyph.

use tendy_core::Stereo;

use crate::vip::{FRAME_HEIGHT, FRAME_WIDTH};

/// A side-by-side picture is two eyes wide; every other mode is one.
pub const SIDE_BY_SIDE_WIDTH: u32 = 2 * FRAME_WIDTH as u32;

/// The size of the picture `mode` composes, in pixels — the size `Machine::frame` reports.
pub const fn frame_size(mode: Stereo) -> (u32, u32) {
    let width = match mode {
        Stereo::SideBySide => SIDE_BY_SIDE_WIDTH,
        Stereo::Anaglyph | Stereo::LeftEye | Stereo::RightEye => FRAME_WIDTH as u32,
    };
    (width, FRAME_HEIGHT as u32)
}

/// Composes the two eye buffers into `out` as RGBA and returns the picture's size.
///
/// `left` and `right` are the VIP's native buffers (`Vip::frames`), `out` must hold
/// `frame_size(mode)`'s pixels at four bytes each. Every pixel is written, so the picture never
/// depends on what was in `out`.
pub fn compose(mode: Stereo, left: &[u8], right: &[u8], out: &mut [u8]) -> (u32, u32) {
    let (width, height) = frame_size(mode);
    let eye_bytes = FRAME_WIDTH * FRAME_HEIGHT;
    assert_eq!(
        left.len(),
        eye_bytes,
        "the left eye buffer is {FRAME_WIDTH}x{FRAME_HEIGHT} shades"
    );
    assert_eq!(
        right.len(),
        eye_bytes,
        "the right eye buffer is {FRAME_WIDTH}x{FRAME_HEIGHT} shades"
    );
    assert_eq!(
        out.len(),
        width as usize * height as usize * 4,
        "a {width}x{height} {mode:?} picture needs {} bytes",
        width as usize * height as usize * 4
    );

    let stride = width as usize;
    for (index, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (y, x) = (index / stride, index % stride);
        // Side by side, the second half of the row is the right eye; elsewhere a pixel's own
        // column is its eye's column.
        let column = x % FRAME_WIDTH;
        let eye = y * FRAME_WIDTH + column;
        let (l, r) = (left[eye], right[eye]);

        *pixel = match mode {
            Stereo::Anaglyph => [l, r, r, 0xFF],
            Stereo::SideBySide if x < FRAME_WIDTH => [l, l, l, 0xFF],
            Stereo::SideBySide => [r, r, r, 0xFF],
            Stereo::LeftEye => [l, l, l, 0xFF],
            Stereo::RightEye => [r, r, r, 0xFF],
        };
    }

    (width, height)
}
