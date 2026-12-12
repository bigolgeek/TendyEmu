//! Turning a photograph of a card into dots: the 1,200 DPI importer (slice C4 of #205).
//!
//! The spec puts photograph-and-fit out of v1 for everything but this spike, and the spike's
//! question is whether a 1,200 DPI scan of a printed strip can be turned back into the dots
//! [`super::dots`] decodes at all. The pass mark is "3 of 3 synthetic strips"
//! (`docs/specs/m24/01-addons.md` §3.10), and the four things the fit has to find are the spec's
//! own list — **pitch, phase, skew, threshold** (§3.4).
//!
//! **Why the fit has to be global.** A strip is printed at 342 dots to the inch (GBATEK, *e-Reader
//! Dotcode Format*), so a 1,200 DPI scan puts one dot pitch every 3.5 pixels: the dots are barely
//! oversampled and a printed dot is about two pixels across. The other half is drift — a strip
//! held half a degree crooked walks several dots out of line from one end to the other, so a search
//! block by block cannot see it. The fit therefore measures the whole strip at once.
//!
//! **How it runs.** [`import`] finds the ink (Otsu's split, [`otsu`]), turns it back straight by the
//! angle whose ink piles into the sharpest horizontal bands, and then reads the lattice off the
//! ink's own profile: projected onto either axis, a strip of dots is a comb of peaks, one per
//! lattice line, and a straight line through the peaks' centres *is* the axis — its pitch and its
//! phase. Every peak is measured over a whole pitch, i.e. from every dot on that line, so the answer
//! does not depend on any one dot and there is nothing to tune: no search, no score, no iteration.
//! The dots are then read off that lattice and the grid handed to C2; a scan with a block C2 cannot
//! read is refused rather than returned part-decoded.
//!
//! **What the scan has to be.** The strip, roughly square to the frame, with its printed area the
//! ink the fit finds: the lattice is anchored on the ink's own edge, so the strip's first dot column
//! is the left of its leftmost address bar and its top row is dot row 0. Cropping a card's border
//! out of a photograph is a problem this slice does not have to solve — a 1,200 DPI scan is cropped
//! to the strip by whatever made it.

use super::dots::{BLOCK_WIDTH, GRID_ROWS, GRID_STRIDE, Grid, LEAD_IN, Strip};

/// The printed dot pitch: GBATEK, *e-Reader Dotcode Format*, prints the dots 342 to the inch, so a
/// scan at `Scan::dpi` puts one pitch every `dpi / 342` pixels.
const DOT_PITCH: f64 = 342.0;
/// How far either side of square the fit looks for the strip's turn, in degrees.
const SKEW_SPAN: f64 = 3.0;
/// Ink below this many pixels is not a strip of dot code, whatever it is.
const MIN_INK: usize = 512;
/// How far from a lattice point the reader looks for that dot, in pixels: a third of a pixel, so the
/// window sits inside the dot rather than reaching for its neighbours. At 3.5 pixels a pitch a dot is
/// two pixels across and the gap between two is barely one, so a window of half a pitch would read a
/// white dot as black off its neighbours, and the sync rows would come out solid.
const WINDOW: f64 = 0.5;
/// How many samples across that window, either way.
const WINDOW_STEPS: i64 = 3;
/// The samples in one window, so a window's ink can be read back as a grey level.
const WINDOW_SAMPLES: f64 = ((2 * WINDOW_STEPS + 1) * (2 * WINDOW_STEPS + 1)) as f64;
/// How finely the ink's profile is binned, in bins to a pitch. Thirty-two leaves every peak five
/// bins wide at a 1,200 DPI scan of a 342 DPI print.
const BINS_PER_PITCH: f64 = 32.0;

/// A grey scan of a card strip: one byte a pixel, 0 black and 255 white.
#[derive(Clone, Copy, Debug)]
pub struct Scan<'a> {
    /// Pixels across.
    pub width: usize,
    /// Pixels down.
    pub height: usize,
    /// The pixels, row after row.
    pub grey: &'a [u8],
    /// The scan's resolution. A strip is printed at 342 dots to the inch, so this is what turns a
    /// pixel count into a pitch.
    pub dpi: u32,
}

impl Scan<'_> {
    /// The paper's grey at a point, interpolated between pixels, white off the image.
    ///
    /// Interpolated rather than read from the nearest pixel because a dot is only about two pixels
    /// wide: the nearest pixel would quantise every measurement to half a dot.
    fn at(&self, x: f64, y: f64) -> f64 {
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let (left, top) = (left as i64, top as i64);
        let mut total = 0.0;
        for (dy, weight_y) in [(0i64, 1.0 - fy), (1, fy)] {
            for (dx, weight_x) in [(0i64, 1.0 - fx), (1, fx)] {
                let weight = weight_x * weight_y;
                if weight == 0.0 {
                    continue;
                }
                let (px, py) = (left + dx, top + dy);
                if px >= 0 && py >= 0 && (px as usize) < self.width && (py as usize) < self.height {
                    total += weight * f64::from(self.grey[py as usize * self.width + px as usize]);
                } else {
                    total += weight * 255.0;
                }
            }
        }
        total
    }
}

/// A strip's dots recovered from a scan, or `None` when the fit found no strip it could read.
///
/// `strip` is which card was photographed — a short strip's 18 blocks or a long one's 28 — because
/// the address bars say so and the caller knows it from the card. Every one of the strip's blocks
/// must come back out of the dots; a scan with a block C2 cannot read is a failed import, not a
/// partial one.
pub fn import(scan: &Scan, strip: Strip) -> Option<Grid> {
    let plan = plan(scan)?;
    let map = read_dots(scan, &plan.lattice, plan.columns);
    register(&map, strip)
}

/// What the scan says about the strip: the lattice its dots are printed on, and how many dot
/// columns of it there is ink for.
struct Plan {
    lattice: Lattice,
    columns: usize,
}

/// Fit the lattice: the ink, the strip's turn, and the two axes' lines.
fn plan(scan: &Scan) -> Option<Plan> {
    if scan.dpi == 0 || scan.grey.len() != scan.width * scan.height {
        return None;
    }
    let ink = ink(scan);
    if ink.len() < MIN_INK {
        return None;
    }
    let nominal = f64::from(scan.dpi) / DOT_PITCH;
    let mut angle = skew(&ink);
    let (mut columns, mut first_u, mut first_v) = (0, 0.0, 0.0);
    let mut lines = (0.0, nominal, 0.0, nominal);
    // Fit, straighten the scan by what the fit measured, fit again. The coarse turn is good to a
    // hundredth of a degree, and a hundredth of a degree walks a row four tenths of a pixel out of
    // line across a strip this wide — which the across axis never feels, and the down axis cannot
    // afford.
    for pass in 0..3 {
        let seen = project(&ink, angle);
        if pass == 0 {
            // The ink's own width counts the strip's dot columns to the nearest whole one, and the
            // lattice's edge snaps to the ink's edge: the strip's first dot column and its top row.
            columns = ((((seen.high_u - seen.low_u) / nominal).round() as usize) + 1)
                .clamp(2, GRID_STRIDE - LEAD_IN);
            first_u = (seen.low_u / nominal).round() * nominal;
            first_v = (seen.low_v / nominal).round() * nominal;
        }
        let (a, p) = axis(&seen.us, first_u, nominal, columns)?;
        // The pitch across is measured; the pitch down is taken to be the same. A strip is printed on
        // a square lattice at 342 dots to the inch, and the scan's resolution is its own — so the
        // only difference the two axes could show is oblong pixels, which a scanner does not have.
        // Down the strip the measurement is worse than useless anyway: at 3.5 pixels a pitch the dots
        // merge into a sheet, where across it they stay a comb, so a pitch fitted down the strip
        // comes out a fraction of a percent short and walks the bottom rows off the dots.
        let (b, q) = (phase(&seen.vs, first_v, p, GRID_ROWS), p);
        lines = (a, p, b, q);
        angle = straighten(&ink, angle, b, q);
    }
    let (a, p, b, q) = lines;
    let (sin, cos) = angle.sin_cos();

    // A fit that leaves the dots' spacing by more than a few percent is not a lattice of dots at
    // this resolution, whatever else it is.
    if (p / nominal - 1.0).abs() > 0.05 || (q / nominal - 1.0).abs() > 0.05 {
        return None;
    }
    if std::env::var_os("TENDY_PHOTO_TRACE").is_some() {
        eprintln!(
            "plan ink {} angle {:.3} a {a:.3} p {p:.4} b {b:.3} q {q:.4} nominal {nominal:.4} columns {columns}",
            ink.len(),
            angle.to_degrees()
        );
    }
    Some(Plan {
        lattice: Lattice {
            sin,
            cos,
            a,
            b,
            p,
            q,
        },
        columns,
    })
}

/// The lattice a strip is printed on, as an affine map of the strip's own dot grid onto the scan.
///
/// `u` runs across the turned-straight strip and `v` down it, and lattice point `(column, row)` sits
/// at `(a + column*p, b + row*q)`: two pitches and an origin. The turn is the scan's, taken out
/// before any of this is measured, so there is no shear left to carry.
#[derive(Clone, Copy, Debug)]
struct Lattice {
    /// The turn the scan was squared up by, as its sine and cosine.
    sin: f64,
    cos: f64,
    /// The strip's own `(u, v)` of lattice point `(0, 0)`.
    a: f64,
    b: f64,
    /// Pixels between neighbouring dots, across and down.
    p: f64,
    q: f64,
}

impl Lattice {
    /// The strip's own `(u, v)` of lattice point `(column, row)`.
    fn point(&self, column: f64, row: f64) -> (f64, f64) {
        (self.a + column * self.p, self.b + row * self.q)
    }

    /// How much ink the window round a lattice point holds — and where its centre is, as an offset
    /// from the point, so the reader can see a phase the lattice got wrong by a fraction of a dot.
    fn window(&self, scan: &Scan, u: f64, v: f64) -> (f64, f64, f64) {
        let step = WINDOW / WINDOW_STEPS as f64;
        let (mut weight, mut du, mut dv) = (0.0, 0.0, 0.0);
        for row in -WINDOW_STEPS..=WINDOW_STEPS {
            for column in -WINDOW_STEPS..=WINDOW_STEPS {
                let (ou, ov) = (column as f64 * step, row as f64 * step);
                let (x, y) = (
                    (u + ou) * self.cos - (v + ov) * self.sin,
                    (u + ou) * self.sin + (v + ov) * self.cos,
                );
                let dark = 255.0 - scan.at(x, y);
                let dark = dark * dark;
                weight += dark;
                du += dark * ou;
                dv += dark * ov;
            }
        }
        (du / weight, dv / weight, weight)
    }
}

/// One axis's lines: pitch and phase, from the peaks of the ink's profile.
///
/// Projected onto an axis, the ink of a strip is a comb — a peak at every lattice line — so the
/// profile's peaks are the lines' positions. Each peak's centre is measured over a whole pitch, i.e.
/// from every dot on that line, which is why the answer is good to a hundredth of a dot where a
/// score over the picture is good to a tenth: the estimator is a mean over hundreds of dots, not one
/// decision. Two passes, the second following the first's line rather than the nominal pitch, so a
/// pitch the ink disagrees with does not walk the windows off their peaks.
fn axis(values: &[f64], first: f64, pitch: f64, count: usize) -> Option<(f64, f64)> {
    let (profile, low, bin) = profile(values, first, pitch, count);
    let mut line = (first, pitch);
    for _ in 0..3 {
        let peaks = measure(&profile, low, bin, line, pitch, count);
        // The first and last lines have ink on one side of them only, so their peaks lean inwards;
        // leaving them out keeps that lean from shrinking the pitch. What is left is fitted, then
        // refitted without the peaks that landed on a neighbour's ink instead of their own.
        let inner = peaks[1..peaks.len().saturating_sub(1)].to_vec();
        let near = through(&inner)?;
        let kept: Vec<(f64, f64)> = inner
            .into_iter()
            .filter(|&(index, centre)| (centre - (near.0 + index * near.1)).abs() < 0.5)
            .collect();
        line = through(&kept)?;
    }
    Some(line)
}

/// One axis's phase, with its pitch taken as given.
fn phase(values: &[f64], first: f64, pitch: f64, count: usize) -> f64 {
    let (profile, low, bin) = profile(values, first, pitch, count);
    let mut at = first;
    for _ in 0..2 {
        let peaks = measure(&profile, low, bin, (at, pitch), pitch, count);
        let inner = &peaks[1..peaks.len().saturating_sub(1)];
        if inner.is_empty() {
            break;
        }
        at = inner
            .iter()
            .map(|&(index, centre)| centre - index * pitch)
            .sum::<f64>()
            / inner.len() as f64;
    }
    at
}

/// One axis's profile, binned finely enough that every peak is several bins wide.
fn profile(values: &[f64], first: f64, pitch: f64, count: usize) -> (Vec<f64>, f64, f64) {
    let bin = pitch / BINS_PER_PITCH;
    let low = first - pitch;
    let high = first + (count as f64 + 1.0) * pitch;
    let bins = ((high - low) / bin).ceil() as usize + 1;
    let mut profile = vec![0.0f64; bins];
    for &value in values {
        if value >= low && value < high {
            profile[((value - low) / bin) as usize] += 1.0;
        }
    }
    (profile, low, bin)
}

/// The centre of the ink near each of `count` lines spaced `pitch` apart from `line`.
fn measure(
    profile: &[f64],
    low: f64,
    bin: f64,
    line: (f64, f64),
    pitch: f64,
    count: usize,
) -> Vec<(f64, f64)> {
    (0..count)
        .map(|index| {
            let index = index as f64;
            (
                index,
                peak(profile, low, bin, line.0 + index * line.1, pitch),
            )
        })
        .collect()
}

/// The centre of the ink in the profile within half a pitch of `guess`.
fn peak(profile: &[f64], low: f64, bin: f64, guess: f64, pitch: f64) -> f64 {
    let from = ((guess - pitch / 2.0 - low) / bin).floor().max(0.0) as usize;
    let to = (((guess + pitch / 2.0 - low) / bin).ceil() as usize).min(profile.len());
    let (mut total, mut sum) = (0.0, 0.0);
    for (at, &count) in profile.iter().enumerate().take(to).skip(from) {
        total += count;
        sum += count * (low + (at as f64 + 0.5) * bin);
    }
    if total < 1.0 { guess } else { sum / total }
}

/// The straight line through `(index, centre)` by least squares.
fn through(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    if points.len() < 2 {
        return None;
    }
    let count = points.len() as f64;
    let (mut sum_x, mut sum_y, mut sum_xx, mut sum_xy) = (0.0, 0.0, 0.0, 0.0);
    for &(x, y) in points {
        sum_x += x;
        sum_y += y;
        sum_xx += x * x;
        sum_xy += x * y;
    }
    let spread = count * sum_xx - sum_x * sum_x;
    if spread.abs() < f64::EPSILON {
        return None;
    }
    let pitch = (count * sum_xy - sum_x * sum_y) / spread;
    Some(((sum_y - pitch * sum_x) / count, pitch))
}

/// Every pixel the scan's threshold calls ink, in image coordinates.
fn ink(scan: &Scan) -> Vec<(f64, f64)> {
    let mut histogram = [0u32; 256];
    for &pixel in scan.grey {
        histogram[usize::from(pixel)] += 1;
    }
    let split = otsu(&histogram);
    let mut points = Vec::new();
    for y in 0..scan.height {
        for x in 0..scan.width {
            if scan.grey[y * scan.width + x] <= split {
                points.push((x as f64, y as f64));
            }
        }
    }
    points
}

/// Otsu's split: the grey level that best separates the scan's two populations — paper and ink —
/// by their between-class variance.
fn otsu(histogram: &[u32; 256]) -> u8 {
    let total: u32 = histogram.iter().sum();
    let sum: f64 = histogram
        .iter()
        .enumerate()
        .map(|(level, &count)| level as f64 * f64::from(count))
        .sum();
    let (mut seen, mut seen_sum) = (0u32, 0.0f64);
    let (mut best, mut best_variance) = (0u8, -1.0f64);
    for (level, &count) in histogram.iter().enumerate() {
        seen += count;
        if seen == 0 {
            continue;
        }
        seen_sum += level as f64 * f64::from(count);
        let behind = total - seen;
        if behind == 0 {
            break;
        }
        let before_mean = seen_sum / f64::from(seen);
        let behind_mean = (sum - seen_sum) / f64::from(behind);
        let variance = f64::from(seen) * f64::from(behind) * (before_mean - behind_mean).powi(2);
        if variance > best_variance {
            best_variance = variance;
            best = level as u8;
        }
    }
    best
}

/// How far the strip is turned, in radians: the angle that makes the ink's rows the sharpest bands.
/// A square strip piles its dots into forty rows; a crooked one smears each row across the image,
/// and the smear is wider the further from square it is.
fn skew(points: &[(f64, f64)]) -> f64 {
    let (mut best, mut best_sharpness) = (0.0f64, -1.0f64);
    // A quarter of a degree at a time over the span, then a fiftieth either side of that, then a
    // five-hundredth: a tenth of a degree of turn is six dots of drift over a long strip, so the
    // last pass is what keeps the shear out of the lattice.
    for (span, steps) in [(SKEW_SPAN, 24usize), (0.25, 10), (0.06, 12)] {
        let step = span * 2.0 / steps as f64;
        for index in 0..=steps {
            let angle = (best - span + step * index as f64).to_radians();
            let sharpness = band_sharpness(points, angle);
            if sharpness > best_sharpness {
                best_sharpness = sharpness;
                best = angle.to_degrees();
            }
        }
    }
    best.to_radians()
}

/// How tightly `points` pile up on horizontal lines once turned by `angle` — the sum of squares of
/// the rows of a one-pixel histogram, which is largest when the ink is in the fewest rows.
fn band_sharpness(points: &[(f64, f64)], angle: f64) -> f64 {
    let (sin, cos) = angle.sin_cos();
    let (mut low, mut high) = (f64::MAX, f64::MIN);
    for &(x, y) in points {
        let v = -x * sin + y * cos;
        low = low.min(v);
        high = high.max(v);
    }
    let mut histogram = vec![0u32; (high - low) as usize + 2];
    for &(x, y) in points {
        histogram[(-x * sin + y * cos - low) as usize] += 1;
    }
    histogram
        .iter()
        .map(|&count| f64::from(count) * f64::from(count))
        .sum()
}

/// The ink in the turned-straight strip's frame: `(u, v)` for every ink pixel, and the extent it
/// covers.
struct Projected {
    us: Vec<f64>,
    vs: Vec<f64>,
    low_u: f64,
    high_u: f64,
    low_v: f64,
    high_v: f64,
}

/// Turn the ink straight: `u` across the strip, `v` down it.
fn project(points: &[(f64, f64)], angle: f64) -> Projected {
    let (sin, cos) = angle.sin_cos();
    let mut seen = Projected {
        us: Vec::with_capacity(points.len()),
        vs: Vec::with_capacity(points.len()),
        low_u: f64::MAX,
        high_u: f64::MIN,
        low_v: f64::MAX,
        high_v: f64::MIN,
    };
    for &(x, y) in points {
        let (u, v) = (x * cos + y * sin, -x * sin + y * cos);
        seen.low_u = seen.low_u.min(u);
        seen.high_u = seen.high_u.max(u);
        seen.low_v = seen.low_v.min(v);
        seen.high_v = seen.high_v.max(v);
        seen.us.push(u);
        seen.vs.push(v);
    }
    seen
}

/// The turn, to a thousandth of a degree and better: after the coarse search, every ink pixel within
/// a third of a pitch of its row says how far off that row it sits, and that offset is the angle's
/// error times the pixel's distance across the strip. A slope through fifty thousand of those is
/// precise where the sharpness score is quantised to its histogram's pixels — and it is the down
/// axis that needs the precision, because the error it removes is a shear of `u * error`.
fn straighten(points: &[(f64, f64)], angle: f64, b: f64, q: f64) -> f64 {
    let (sin, cos) = angle.sin_cos();
    let (mut count, mut sum_u, mut sum_r, mut sum_uu, mut sum_ur) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &(x, y) in points {
        let u = x * cos + y * sin;
        let v = -x * sin + y * cos;
        // How far off its row this pixel is, counting only the pixels close enough to the row that
        // they are certainly its own.
        let gone = v - b - q * ((v - b) / q).round();
        if gone.abs() > 0.3 {
            continue;
        }
        count += 1.0;
        sum_u += u;
        sum_r += gone;
        sum_uu += u * u;
        sum_ur += u * gone;
    }
    let spread = count * sum_uu - sum_u * sum_u;
    if count < 512.0 || spread.abs() < f64::EPSILON {
        return angle;
    }
    angle + (count * sum_ur - sum_u * sum_r) / spread
}

/// The dots on the lattice, one byte a dot: `true` where the paper is dark.
///
/// The map is one dot larger than the strip on every side, so the alignment search has somewhere to
/// look; lattice row -1 is map row 0 and lattice column -1 is map column 0.
struct Map {
    columns: usize,
    rows: usize,
    dots: Vec<bool>,
}

impl Map {
    /// Whether lattice point `(column, row)` came out black. Off the map is white.
    fn dot(&self, row: i64, column: i64) -> bool {
        let (r, c) = (row + 1, column + 1);
        if r < 0 || c < 0 {
            return false;
        }
        let (r, c) = (r as usize, c as usize);
        r < self.rows && c < self.columns && self.dots[r * self.columns + c]
    }
}

/// Read the dots off the lattice: a window round every lattice point, split by the windows' own
/// Otsu threshold, since the windows are what has to be classified and not the whole scan.
///
/// The window is what makes this readable at all: a dot is about two pixels across, so a single
/// sample half a pixel off its centre can read as paper, while forty-nine samples averaged stay
/// well clear of the paper's own level.
fn read_dots(scan: &Scan, lattice: &Lattice, columns: usize) -> Map {
    let (rows, columns) = (GRID_ROWS + 2, columns + 2);
    let mut values = Vec::with_capacity(rows * columns);
    let mut histogram = [0u32; 256];
    let mut darkest = (0u8, 0i64, 0i64);
    for row in -1..rows as i64 - 1 {
        for column in -1..columns as i64 - 1 {
            let grey = window_grey(scan, lattice, column as f64, row as f64);
            if grey > darkest.0 {
                darkest = (grey, column, row);
            }
            histogram[usize::from(grey)] += 1;
            values.push(grey);
        }
    }
    let split = otsu(&histogram);
    if std::env::var_os("TENDY_PHOTO_TRACE").is_some() {
        let above = values.iter().filter(|&&value| value > split).count();
        let low = values.iter().copied().min().unwrap_or(0);
        let high = values.iter().copied().max().unwrap_or(0);
        eprintln!(
            "darkest dot at column {column} row {row} level {high}",
            column = darkest.1,
            row = darkest.2
        );
        let mut around = String::new();
        for row in 14..=18 {
            for column in 0..=4 {
                around.push_str(&format!(
                    "{:3} ",
                    window_grey(scan, lattice, column as f64, row as f64)
                ));
            }
            around.push('\n');
        }
        eprintln!(
            "read split {split} above {above} of {} grey {low}..{high}\naround the first bar:\n{around}",
            values.len()
        );
    }
    Map {
        columns,
        rows,
        dots: values.iter().map(|&value| value > split).collect(),
    }
}

/// A lattice point's grey level: the root mean square darkness in a window around it.
fn window_grey(scan: &Scan, lattice: &Lattice, column: f64, row: f64) -> u8 {
    let (u, v) = lattice.point(column, row);
    let (_, _, weight) = lattice.window(scan, u, v);
    window_level(weight)
}

/// A window's ink as a grey level: the root mean square of the darkness over the window, so a dot
/// reads dark and paper reads light on the same 0–255 scale the scan uses.
fn window_level(weight: f64) -> u8 {
    (weight / WINDOW_SAMPLES).sqrt().min(255.0) as u8
}

/// The grid a map makes, with every dot moved `row_shift` rows and `column_shift` columns — the
/// alignments the fit could not resolve, a whole dot at a time.
fn dots_for(map: &Map, row_shift: i64, column_shift: i64) -> Vec<u8> {
    let mut dots = vec![0u8; GRID_ROWS * GRID_STRIDE];
    let columns = map.columns - 2;
    for row in 0..GRID_ROWS as i64 {
        for column in 0..columns as i64 {
            if map.dot(row + row_shift, column + column_shift) {
                dots[row as usize * GRID_STRIDE + LEAD_IN + column as usize] = 1;
            }
        }
    }
    dots
}

/// The grid C2 can read every block of, or `None` when some block comes back unreadable.
///
/// Each block is placed under the alignment its own marks accept, not the strip's best single
/// alignment. The marks at the head of a block — its two anchors, its 17-dot address bar and its
/// alignment rows — are printed for exactly this, and they carry no error correction: one misread
/// dot among them and the block is unreadable however good its data is. A scan's phase drifts
/// across a card by a fraction of a dot, which at 3.5 pixels a dot is enough to cost a block, so
/// the nine alignments are tried per block and the one that frames the block is the one kept.
fn register(map: &Map, strip: Strip) -> Option<Grid> {
    let mut shifts = Vec::with_capacity(9);
    for row_shift in -1..=1 {
        for column_shift in -1..=1 {
            shifts.push(dots_for(map, row_shift, column_shift));
        }
    }
    let mut dots = vec![0u8; GRID_ROWS * GRID_STRIDE];
    for index in 0..strip.blocks() {
        let from = LEAD_IN + BLOCK_WIDTH * index;
        let mut framed = false;
        for candidate in &shifts {
            let Some(grid) = Grid::from_dots(strip, candidate) else {
                continue;
            };
            if grid.read_block(index).is_none() {
                continue;
            }
            for row in 0..GRID_ROWS {
                let at = row * GRID_STRIDE + from;
                dots[at..at + BLOCK_WIDTH].copy_from_slice(&candidate[at..at + BLOCK_WIDTH]);
            }
            framed = true;
            break;
        }
        if !framed {
            return None;
        }
    }
    Grid::from_dots(strip, &dots)
}

/// TEMPORARY: the recovered grid, for the test's diagnostics. Deleted before this lands.
#[doc(hidden)]
pub fn debug_dots(scan: &Scan, strip: Strip) -> Option<Vec<u8>> {
    let plan = plan(scan)?;
    let map = read_dots(scan, &plan.lattice, plan.columns);
    let mut best: Option<(usize, Vec<u8>)> = None;
    for row_shift in -1..=1 {
        for column_shift in -1..=1 {
            let dots = dots_for(&map, row_shift, column_shift);
            let Some(grid) = Grid::from_dots(strip, &dots) else {
                continue;
            };
            let blocks = (0..strip.blocks())
                .filter(|&index| grid.read_block(index).is_some())
                .count();
            if best.as_ref().is_none_or(|(count, _)| blocks > *count) {
                best = Some((blocks, dots));
            }
        }
    }
    best.map(|(_, dots)| dots)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Otsu's split of a histogram with two sharp modes is between them, not in either.
    #[test]
    fn the_threshold_splits_paper_from_ink() {
        let mut histogram = [0u32; 256];
        histogram[20] = 300;
        histogram[21] = 200;
        histogram[230] = 900;
        histogram[231] = 400;
        let split = otsu(&histogram);
        assert!(
            (21..230).contains(&split),
            "the split is the valley, not {split}"
        );
    }

    /// A comb of peaks a known pitch apart comes back at that pitch and that phase, even when every
    /// dot is a third of a dot off its line and paper fills the gaps between them.
    #[test]
    fn the_ink_of_a_strip_is_a_comb_at_the_pitch_it_was_printed_at() {
        let pitch = 3.5088;
        let first = 7.25;
        let mut values = Vec::new();
        for line in 0..40 {
            let centre = first + line as f64 * pitch;
            for step in 0..24 {
                let jitter = (step as f64 * 0.7).sin() * 0.3;
                values.push(centre + jitter);
            }
            // Paper between the dots, which is what makes a window's centre an average rather than
            // a guess.
            for step in 0..3 {
                values.push(centre + pitch * (0.35 + 0.1 * step as f64));
            }
        }
        let (start, found) = axis(&values, first, pitch, 40).expect("a line");
        assert!((found - pitch).abs() < 0.002, "pitch {found}, not {pitch}");
        assert!((start - first).abs() < 0.1, "phase {start}, not {first}");
    }

    /// A line through points that lie on one comes back through them.
    #[test]
    fn the_line_through_the_peaks_is_the_one_they_lie_on() {
        let points: Vec<(f64, f64)> = (0..40)
            .map(|index| (f64::from(index), 7.5 + 3.5088 * f64::from(index)))
            .collect();
        let (start, pitch) = through(&points).expect("a line");
        assert!((start - 7.5).abs() < 1e-9, "start {start}");
        assert!((pitch - 3.5088).abs() < 1e-9, "pitch {pitch}");
    }
}
