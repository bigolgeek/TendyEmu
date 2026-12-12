//! The segment renderer: the picture is the latch, painted through a per-model segment map
//! (`03-game-and-watch.md` §5).
//!
//! The part drives 72 segment pins: nine output groups of four, on two backplane rows, H1 and H2
//! (the [`Latch`]'s two nibble arrays). A printed segment is one pin — a rectangle on the canvas
//! that is lit while its pin is — so a model's panel is a list of rectangles with a pin each, and
//! the renderer is a fill per rectangle.
//!
//! **The maps are ours and approximate.** No Game & Watch artwork ships and no dump is
//! shippable, so each map is a clean-room sketch of the printed panel: the elements a player
//! sees, at roughly the places the panel prints them. The pin each element is wired to is this
//! map's own ordering — group 0's four bits, then group 1's, and so on — not a trace of the
//! board; a dump that disagrees is fixed by editing the map, never the renderer. Until a
//! teardown says otherwise, the app calls this a clean-room panel.
//!
//! `frame_checksum()` is not here on purpose: it hashes the latch bytes, so repainting — a map
//! edit, a palette change — never moves a pin.

use crate::sm5a::Latch;

/// The canvas every single-screen model paints: 640×480 RGBA (`03-game-and-watch.md` §5).
pub const SCREEN_WIDTH: u16 = 640;
/// Rows on [`SCREEN_WIDTH`]'s canvas.
pub const SCREEN_HEIGHT: u16 = 480;

/// Segment groups on the part: nine nibbles per backplane row.
pub const GROUPS: usize = 9;
/// Segment pins on the part: nine groups of four, on each of two rows.
pub const PINS: usize = GROUPS * 4 * 2;

/// The panel's palette: a dark red-black LCD, with a faint ghost where a segment is off.
pub const BACKGROUND: [u8; 4] = [12, 10, 10, 0xff];
/// An unlit segment: the ghost that makes the panel read as a panel.
pub const OFF: [u8; 4] = [34, 24, 24, 0xff];
/// A lit segment.
pub const ON: [u8; 4] = [198, 42, 34, 0xff];

/// One segment pin: a bit of one latch nibble, on one backplane row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    /// Output group, 0-8: which nibble of the row holds the bit.
    pub group: u8,
    /// Bit within that nibble, 0-3.
    pub bit: u8,
    /// Backplane row: 0 is H1 (the W latch), 1 is H2 (the W′ shift register).
    pub common: u8,
}

impl Pin {
    /// The pin at `index` in the order the maps below use: group 0's four bits, then group 1's,
    /// up to group 8, and the same again on H2.
    pub const fn at(index: u8) -> Pin {
        let per_row = (GROUPS * 4) as u8;
        Pin {
            group: (index % per_row) / 4,
            bit: index % 4,
            common: index / per_row,
        }
    }

    /// Whether `latch` has this pin lit. A display the program switched off lights nothing.
    pub fn lit(self, latch: &Latch) -> bool {
        if !latch.on {
            return false;
        }
        let row = if self.common == 0 {
            &latch.h1
        } else {
            &latch.h2
        };
        row[self.group as usize] & (1 << self.bit) != 0
    }
}

/// A rectangle on the canvas, in pixels from the top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: u16,
    /// Top edge.
    pub y: u16,
    /// Width in pixels.
    pub w: u16,
    /// Height in pixels.
    pub h: u16,
}

impl Rect {
    /// A rectangle.
    pub const fn new(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect { x, y, w, h }
    }

    /// The pixel at the rectangle's middle, which is inside it for any non-empty rectangle.
    pub const fn centre(self) -> (u16, u16) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

/// One printed segment: a rectangle and the one pin that lights it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// The area the segment fills.
    pub rect: Rect,
    /// The pin it is wired to.
    pub pin: Pin,
}

/// A seven-segment digit: one box and the pin its top bar is wired to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Digit {
    /// The box the digit fills.
    pub rect: Rect,
    /// The pin of the top bar; the other six follow it in [`digit_bars`] order.
    pub base: u8,
}

/// One thing a panel prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    /// A single segment.
    Segment(Segment),
    /// A seven-segment digit.
    Digit(Digit),
}

impl Element {
    /// A segment at `(x, y, w, h)`, wired to the pin at `pin` in the map order.
    pub const fn seg(x: u16, y: u16, w: u16, h: u16, pin: u8) -> Element {
        Element::Segment(Segment {
            rect: Rect::new(x, y, w, h),
            pin: Pin::at(pin),
        })
    }

    /// A digit in the box `(x, y, w, h)`, its top bar on the pin at `base`.
    pub const fn digit(x: u16, y: u16, w: u16, h: u16, base: u8) -> Element {
        Element::Digit(Digit {
            rect: Rect::new(x, y, w, h),
            base,
        })
    }
}

/// The seven bars of a digit box and each bar's pin offset from the digit's base pin, in the
/// order top, upper right, lower right, bottom, lower left, upper left, middle.
pub const fn digit_bars(rect: Rect) -> [(Rect, u8); 7] {
    let Rect { x, y, w, h } = rect;
    let bar = h / 8;
    let half = h / 2;
    let tall = half - bar - bar / 2;
    [
        (Rect::new(x + bar, y, w - 2 * bar, bar), 0),
        (Rect::new(x + w - bar, y + bar, bar, tall), 1),
        (Rect::new(x + w - bar, y + half + bar / 2, bar, tall), 2),
        (Rect::new(x + bar, y + h - bar, w - 2 * bar, bar), 3),
        (Rect::new(x, y + half + bar / 2, bar, tall), 4),
        (Rect::new(x, y + bar, bar, tall), 5),
        (Rect::new(x + bar, y + half - bar / 2, w - 2 * bar, bar), 6),
    ]
}

/// A model's panel: the canvas it paints and every element it prints.
pub struct Panel {
    /// The `gnw.model` settings id the panel belongs to (`model::Model::id`).
    pub id: &'static str,
    /// Canvas width, in pixels.
    pub width: u16,
    /// Canvas height, in pixels.
    pub height: u16,
    /// Every element on the panel, in reading order.
    pub elements: &'static [Element],
}

impl Panel {
    /// Bytes one frame of this panel needs: four per pixel.
    pub const fn rgba_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// Every printed segment on the panel, digits expanded bar by bar, in reading order — the
    /// panel as data a test or a tool can walk.
    pub fn cells(&self) -> Vec<(Rect, Pin)> {
        let mut cells = Vec::new();
        for element in self.elements {
            match element {
                Element::Segment(segment) => cells.push((segment.rect, segment.pin)),
                Element::Digit(digit) => {
                    for (rect, offset) in digit_bars(digit.rect) {
                        cells.push((rect, Pin::at(digit.base + offset)));
                    }
                }
            }
        }
        cells
    }
}

/// Paints `latch` through `panel` into `out`, which must hold [`Panel::rgba_bytes`] bytes.
///
/// Every segment is painted, lit or ghosted, so the canvas never depends on what was in `out`;
/// two renders of the same latch are byte-identical.
pub fn render(latch: &Latch, panel: &Panel, out: &mut [u8]) {
    assert_eq!(
        out.len(),
        panel.rgba_bytes(),
        "a {}×{} panel needs {} bytes",
        panel.width,
        panel.height,
        panel.rgba_bytes()
    );

    fill(out, BACKGROUND);
    for element in panel.elements {
        match element {
            Element::Segment(segment) => {
                let colour = if segment.pin.lit(latch) { ON } else { OFF };
                fill_rect(out, panel.width, panel.height, segment.rect, colour);
            }
            Element::Digit(digit) => {
                for (rect, offset) in digit_bars(digit.rect) {
                    let colour = if Pin::at(digit.base + offset).lit(latch) {
                        ON
                    } else {
                        OFF
                    };
                    fill_rect(out, panel.width, panel.height, rect, colour);
                }
            }
        }
    }
}

/// Fills the whole canvas with `colour`.
fn fill(out: &mut [u8], colour: [u8; 4]) {
    for pixel in out.as_chunks_mut::<4>().0 {
        *pixel = colour;
    }
}

/// Fills `rect` with `colour`, clipped to the canvas.
fn fill_rect(out: &mut [u8], width: u16, height: u16, rect: Rect, colour: [u8; 4]) {
    let x0 = rect.x.min(width) as usize;
    let x1 = rect.x.saturating_add(rect.w).min(width) as usize;
    let y0 = rect.y.min(height) as usize;
    let y1 = rect.y.saturating_add(rect.h).min(height) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let row = width as usize * 4;
    for y in y0..y1 {
        let start = y * row + x0 * 4;
        let end = y * row + x1 * 4;
        for pixel in out[start..end].as_chunks_mut::<4>().0 {
            *pixel = colour;
        }
    }
}

/// Every panel this build draws, in the model table's order (`model::MODELS`).
static PANELS: [&Panel; 5] = [&BALL, &FLAGMAN, &VERMIN, &FIRE, &JUDGE];

/// The panel for a `gnw.model` settings id, if this build draws it.
pub fn panel(id: &str) -> Option<&'static Panel> {
    PANELS.iter().copied().find(|panel| panel.id == id)
}

/// Every panel this build draws.
pub fn panels() -> &'static [&'static Panel] {
    &PANELS
}

/// Ball (AC-01): two jugglers, the balls between them, and the score-and-time block in the upper
/// right — the panel's four digits and its playfield, sketched.
static BALL: Panel = Panel {
    id: "ball",
    width: SCREEN_WIDTH,
    height: SCREEN_HEIGHT,
    elements: &[
        // Score, two digits.
        Element::digit(452, 28, 30, 48, 0),
        Element::digit(490, 28, 30, 48, 7),
        // Clock, two digits.
        Element::digit(540, 28, 30, 48, 14),
        Element::digit(578, 28, 30, 48, 21),
        // The left juggler's arms, up and down.
        Element::seg(96, 292, 72, 16, 28),
        Element::seg(96, 356, 72, 16, 29),
        // The right juggler's arms, up and down.
        Element::seg(472, 292, 72, 16, 30),
        Element::seg(472, 356, 72, 16, 31),
        // Down the left: three heights a ball passes through.
        Element::seg(176, 336, 28, 28, 32),
        Element::seg(208, 268, 28, 28, 33),
        Element::seg(240, 200, 28, 28, 34),
        // The right side, mirrored.
        Element::seg(436, 336, 28, 28, 35),
        Element::seg(404, 268, 28, 28, 36),
        Element::seg(372, 200, 28, 28, 37),
        // The top of the arc, where a ball hangs before it falls back.
        Element::seg(306, 140, 28, 28, 38),
        // A ball on its way down the middle.
        Element::seg(306, 200, 28, 28, 39),
    ],
};

/// Flagman (FL-02): the flag positions down the left, the four numbered flags the game asks for
/// across the top, and the score at the right.
static FLAGMAN: Panel = Panel {
    id: "flagman",
    width: SCREEN_WIDTH,
    height: SCREEN_HEIGHT,
    elements: &[
        // The four numbered positions, 1 to 4.
        Element::digit(112, 28, 30, 48, 0),
        Element::digit(172, 28, 30, 48, 7),
        Element::digit(232, 28, 30, 48, 14),
        Element::digit(292, 28, 30, 48, 21),
        // The score.
        Element::digit(516, 28, 30, 48, 28),
        Element::digit(554, 28, 30, 48, 35),
        // The flagman's arm, at three heights.
        Element::seg(64, 380, 96, 18, 42),
        Element::seg(64, 320, 96, 18, 43),
        Element::seg(64, 260, 96, 18, 44),
    ],
};

/// Vermin (MT-03): four holes with a mole each, the mallet over them, and three score digits.
static VERMIN: Panel = Panel {
    id: "vermin",
    width: SCREEN_WIDTH,
    height: SCREEN_HEIGHT,
    elements: &[
        // The score.
        Element::digit(470, 28, 30, 48, 0),
        Element::digit(508, 28, 30, 48, 7),
        Element::digit(546, 28, 30, 48, 14),
        // The moles, one per hole.
        Element::seg(112, 372, 44, 52, 21),
        Element::seg(232, 372, 44, 52, 22),
        Element::seg(352, 372, 44, 52, 23),
        Element::seg(472, 372, 44, 52, 24),
        // The mallet, over each hole.
        Element::seg(146, 320, 34, 20, 25),
        Element::seg(266, 320, 34, 20, 26),
        Element::seg(386, 320, 34, 20, 27),
        Element::seg(506, 320, 34, 20, 28),
        // Lives, down the left.
        Element::seg(48, 340, 26, 26, 29),
        Element::seg(48, 382, 26, 26, 30),
        Element::seg(48, 424, 26, 26, 31),
    ],
};

/// Fire (FR-27): the burning building with its windows, the firemen's net below, three digits.
static FIRE: Panel = Panel {
    id: "fire",
    width: SCREEN_WIDTH,
    height: SCREEN_HEIGHT,
    elements: &[
        // The score.
        Element::digit(470, 28, 30, 48, 0),
        Element::digit(508, 28, 30, 48, 7),
        Element::digit(546, 28, 30, 48, 14),
        // The flames along the top of the building.
        Element::seg(180, 120, 40, 34, 21),
        Element::seg(252, 120, 40, 34, 22),
        Element::seg(324, 120, 40, 34, 23),
        Element::seg(396, 120, 40, 34, 24),
        // The people in the windows, jumping.
        Element::seg(180, 196, 40, 52, 25),
        Element::seg(252, 196, 40, 52, 26),
        Element::seg(324, 196, 40, 52, 27),
        Element::seg(396, 196, 40, 52, 28),
        // The net, at three heights.
        Element::seg(184, 396, 248, 18, 29),
        Element::seg(204, 344, 208, 18, 30),
        Element::seg(224, 292, 168, 18, 31),
    ],
};

/// Judge (IP-15): the number to answer, the score, and the judge's hammer.
static JUDGE: Panel = Panel {
    id: "judge",
    width: SCREEN_WIDTH,
    height: SCREEN_HEIGHT,
    elements: &[
        // The score.
        Element::digit(112, 28, 30, 48, 0),
        Element::digit(150, 28, 30, 48, 7),
        // The number the judge holds up.
        Element::digit(480, 28, 30, 48, 14),
        Element::digit(518, 28, 30, 48, 21),
        // The hammer, at three heights.
        Element::seg(232, 250, 96, 20, 28),
        Element::seg(232, 300, 96, 20, 29),
        Element::seg(232, 350, 96, 20, 30),
        // The four verdict marks.
        Element::seg(120, 300, 26, 26, 31),
        Element::seg(120, 340, 26, 26, 32),
        Element::seg(120, 380, 26, 26, 33),
        Element::seg(120, 420, 26, 26, 34),
    ],
};
