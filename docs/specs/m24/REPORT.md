# M24 spike: reading a strip from a 1,200 DPI scan

Spec: [`01-addons.md`](01-addons.md) §3.4 (photographs are out of v1, pass mark 3 of 3 strips),
row C4 in §3.10. Issue #205, slice C4.

## Answer

**Half of it works, and the half that does not is not the fitting.**

The lattice fit succeeds. From a synthetic 1,200 DPI photograph — the strip rotated 0.35°, its
pitch stretched, blurred with a `[1,2,1]/4` kernel and grained — the spike recovers the dot
lattice to within a thousandth of a pitch, and reads **99.98% of the strip's dots correctly**
(22,050 dots, 3 to 4 wrong on the best run). Pitch, phase, skew and threshold are each estimated
once per strip, as §3.4 requires, and the fit is a projection-profile fit: projected onto an axis,
a strip's ink is a comb, and a comb's peaks are the lattice lines, each measured from every dot on
that line rather than from a decision per dot.

What stops the round trip is the format, not the optics: every e-Reader block opens with marks —
two anchors, a 17-dot address bar and two alignment rows — and **those marks carry no error
correction**. One misread dot among them and the block is unreadable however sound its data is.
At 3–4 misread dots a strip, that is 3–4 dead blocks, and the importer refuses a strip it cannot
read whole. `dots.rs`'s `read_block` is C2's, unchanged; this spike will not weaken it.

So the pass mark — 3 of 3 strips — is **not met**, and per the ticket this lands as the harness
plus the importer, with the acceptance test ignored and the reason on it.

## What was tried

Ordered by what it cost, because the first three are traps the next slice should not re-walk.

1. **Least-squares fit over per-window ink centroids.** Every dot's position estimated from its own
   window, then a plane fitted through all of them. Fails for a reason that is structural: the
   windows are chosen from ink, so the estimator measures its own selection. Fits that looked
   convergent were fitting noise; the pitch wandered between 3.49 and 3.52 while the residual fell.
2. **Mean-shift window centring, to cure the same bias.** Worse: a blank window crawls onto its
   neighbour's dot, and 71% of windows came back as ink.
3. **A pitch read down the strip.** Rows merge into a sheet at 3.5 pixels a dot (the dot is two
   pixels, the gap one), where columns stay a comb, so a pitch fitted down the strip reads a
   fraction of a percent short — 3.4927 against a true 3.5088 — and walks the last rows off their
   dots. The pitch across is measured and the pitch down is taken as equal. That assumes square
   pixels, which is what a scanner has; oblong pixels are out of scope.
4. **Refining the turn from the ink.** The coarse search is good to about 0.01°, which over a
   636-column strip smears a row by 0.4 pixels — invisible across the strip, fatal down it. The
   refinement takes every ink pixel within a third of a pitch of its row, fits the offset across
   the strip, and corrects the angle by that slope. It buys about a hundredth of a degree.
5. **A tight read window.** A dot is two pixels across and its gap one, so the read window is half
   a pixel each way, 49 samples: wide enough for a stable level, narrow enough not to read the
   neighbour's dot. Wider windows read the alternating sync rows as solid black.

## What would close it

- **Per-block mark tolerance.** The marks exist so a block can be framed on its own; the importer
  already tries all nine whole-dot alignments per block, which is not enough because the residual
  error is sub-dot. Re-framing a block by its own anchors, to a fraction of a dot, would spend the
  redundancy the format actually has instead of demanding a perfect read.
- **A second read at a sub-pixel offset**, taking the darker of the two only for dots near the
  threshold. This biases toward ink, so it needs the block's marks to check it.
- **RS over the marks.** Not ours to add: `read_block` is a port of mGBA's.

## The harness

`crates/tendy-gba/tests/gba_ereader_photo.rs`. Three strips — short `.raw`, long `.raw`, short
`.bin` — are rendered from C2's own writer at 1,200 DPI (3.5088 pixels a dot), each with its own
rotation, stretch, blur and grain, then read back and required to equal what was written. No real
card scan and no firmware is committed or read; §3.7's rule holds.

`crates/tendy-gba/src/ereader/photo.rs` is the importer: `Scan` (a grey image and its DPI) in,
`Grid` out, via `otsu`, `skew`, `project`/`straighten`, `axis`/`phase`, `read_dots`, `dots_for`
and `register`. It is not wired into `scan_card`: photographs are out of v1 (§3.4), so nothing in
the emulator calls it yet.
