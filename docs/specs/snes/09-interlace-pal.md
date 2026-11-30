# 09. Interlace, the 512-wide picture, overscan and PAL/50 Hz timing

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/COMPAT-snes.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md`, `docs/SGB-SOUND.md` and `jobs/…` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** none to build; its state round-trip test waits for the v1 save-state defect (§7) · **Size:** L
**Library rows:** 0 refused / 0 `pal:` rows — no row is refused for this, and the measured library (`docs/COMPAT-snes.md`, 763 images on `331da81`) holds no PAL image. Rows that *may* move are the titles that turn on high resolution, interlace or overscan; the only one a permitted source names is `Jurassic Park` (snes.nesdev.org, below). The full list is measured by the probe in §5.

## 1. Why

`SPEC.md` §3, out of scope for v1: *"PAL/NTSC-50 timing and the 512×448 interlaced picture"*, and the
v2 order line: *"v2, in this rough order: coprocessors one at a time (DSP-1 family first, it is a
lookup table), interlace, second pad, rewind, TAS."*

v1 draws every frame at 256×224 (`src/lib.rs`: `WIDTH = 256`, `HEIGHT = 224`), renders BG modes 5 and
6 from "the even dot of each pixel pair — the main screen's half" (`docs/DESIGN.md` §5.9, marked
`UNVERIFIED:` there as a decision), runs every cartridge at NTSC timing, and tells the player so with the
notice `PAL cartridge, NTSC timing` (`src/cart/refusal.rs:19`). `$213F` bit 7 (the field) never toggles
(`src/ppu/mod.rs`: `field` is assigned only in `Ppu::new` and `load_state`) and bit 4 (PAL) always reads 0
(`src/ppu/mod.rs:339`). This issue makes the picture the size the cartridge asked for and the clock the
region the cartridge is.

## 2. What the hardware does

**Resolution.** fullsnes "SNES PPU Resolution": *"The physical resolution (of the TV Screen) is: 256x224
for 60Hz (NTSC) consoles, 256x264 for 50Hz (PAL) consoles. The 50Hz/60Hz cannot be changed by software
(it can be only changed by modding some pins on the mainboard)."*,
and *"The vertical resolution is software-selectable, 224 or 239 lines"*.

**SETINI (`$2133`).** fullsnes "2133h - SETINI - Display Control 2 (W)": bit 3 *"Horizontal Pseudo 512
Mode"*, bit 2 *"BG V-Direction Display (0=224 Lines, 1=239 Lines)"*, bit 1 *"OBJ V-Direction Display
(0=Low, 1=High Resolution/Smaller OBJs)"*, bit 0 *"V-Scanning (0=Non Interlace, 1=Interlace)"*.
snes.nesdev.org "PPU registers", SETINI, says the same bits as `EX.. HOiI` and adds:

- *"Screen interlacing causes every odd frame to lower its picture scanlines half a line between the even
  frames. When enabled, this produces a 480i picture composed of 2 frames (fields)"*; *"When interlacing
  is enabled for BG mode 5 or 6, the BG layers are automatically interlaced to give a view of the
  background that has double the vertical resolution in 480i"*.
- *"OBJ interlacing interlaces the sprites to double their vertical resolution in 480i. Sprite pixels
  will appear half as tall."*
- *"Overscan mode enables the full 239 line picture when set, instead of only 224 … Setting this causes
  NMI/vblank to begin 8 lines later"*.
- *"High-res mode doubles the horizontal output resolution from 256 to 512 pixels. In most BG modes this
  causes the sub screen to render pixels on even columns … and the main screen to render on odd columns.
  This is sometimes called "pseudo-hires". Some games use this for a transparency effect (Kirby's
  Dreamland 3, Jurassic Park)"*; *"In BG modes 5 and 6, this high-res is forced, but the BG layers are
  automatically interleaved to double their horizontal resolution"*.

**BGMODE.** snes.nesdev.org "PPU registers", BGMODE table: modes 5 and 6 are *"Fixed 16 pixel char width.
Forced high-res mode."*

**Hi-res notes.** fullsnes "SNES PPU Resolution", "Hires Notes": *"Vertical BG Scrolling is counted in
half-pixels (only when using true hv-hires)"*; *"both main/subscreen pixels are forced to use Color 0 as
backdrop color (rather than using COLDATA setting as subscreen backdrop) (this applies for both
true+pseudo hires)"*; *"Window X1/X2 coordinates are always counted in full-pixels"*; *"OBJ X/Y
coordinates are always counted in full-pixels."*

**STAT78 (`$213F`).** fullsnes "213Fh - STAT78": bit 7 *"Current Interlace-Frame (0=1st, 1=2nd Frame)"*,
bit 4 *"Frame Rate (PPU2.Pin30) (0=NTSC/60Hz, 1=PAL/50Hz)"*. snes.nesdev.org agrees: *"0: 262 or 525i
lines = 60Hz, 1: 312 or 625i lines = 50Hz (PPU2 pin 30)"*.

**The field and the line count.** fullsnes "SNES Timing H/V Events": *"H=1, V=0 toggle interlace FIELD
flag"*; *"V=225/240 Begin of Vblank Period (NMI, joypad read, reload OAMADD)"*; *"V=261/311 Last Line (in
normal frames)"*; *"V=262/312 Extra scanline (occurs only in Interlace Field=0)"*. fullsnes "SNES PPU
Timers and Status": *"V Counter values range from 0 to 261 in NTSC mode (262 is possible every other
frame when interlace is active) and 0 to 311 in PAL mode"*.

**PAL clocks.** fullsnes "SNES Timing Oscillators": *"PAL master clock 21.2813700MHz (17.7344750MHz*6/5)"*,
*"PAL frame rate 50.00697891Hz (21.281370MHz/(312*1364))"*; the APU oscillator is one crystal for both
regions, *"APU oscillator 24.576MHz"*. snes.nesdev.org "Timing": *"PAL: 21.281370 MHz (4.8 times chroma).
This is synthesized by multiplying a 17.734475 MHz (4 times chroma) crystal by 6/5."* The line is the
same 1364 master clocks in both regions (fullsnes "SNES Timing H/V Counters": *"Scanline Length 1364
master cycles (341 dot cycles)"*).

**Short and long lines.** fullsnes "SNES Timing H/V Counters": *"Short Line --> at 60Hz frame rate +
interlace=off + field=1 + line=240"*, *"Long Line --> at 50Hz frame rate + interlace=on + field=1 +
line=311"*; snes.nesdev.org "Timing" adds *"These adjusted scanlines are always during vertical blank, so
they do not affect the visible picture directly"*.

**Region of a cartridge.** fullsnes "Country (FFD9h)", already cited by `src/cart/header.rs:59`:
`$02-$0C` and `$11` are the PAL systems; `Header::is_pal()` reads it.

`UNVERIFIED:` the moment the PPU samples SETINI bit 0 (and bit 2) for a frame; no permitted source
says. **Decision:** sampled once at V=0 for the whole frame. Test that settles it on hardware: a
cartridge that writes `$2133` mid-frame and photographs the result; the emulator test
`interlace_is_sampled_at_line_zero` pins the decision.

`UNVERIFIED:` fullsnes's "Pseudo Vertical High-Resolution (SETINI.0) (Interlace)" subsection is elided
(`...`) in the cached copy, so what a non-5/6 BG mode draws on the second field is taken from
snes.nesdev.org's sentence above: the same picture, half a line lower. Test that settles it: hand-built
image in mode 1 with interlace on, field 0 and field 1 frames compared; the spec pins "identical rows".

## 3. What we build

### 3.1 Region

- `src/cart/header.rs` keeps `is_pal()`. A new `enum Region { Ntsc, Pal }` lives in `src/timing.rs`'s
  machine-side half or a new `src/region.rs` (implementer's call; a new module needs one `pub mod` line
  in `src/lib.rs`, see §3.7).
- `Bus` gains `region: Region`, chosen in `Bus::new(cart)` from `cart.header.is_pal()` and overridable
  by `Bus::set_region` **before the first frame** (the front end does this in `Session::open`, where the
  concrete `Machine` exists before it is boxed — `src/main.rs:262`). `Machine::new`'s signature does not
  change.
- Per region: lines per frame (262 / 312), last line (261 / 311), master clock for the APU accumulator
  (21 477 272 / 21 281 370 Hz — the APU crystal stays 24.576 MHz, so the master-to-SPC ratio is the only
  thing that moves), and the frame rate the pacer and the bar use (60.0985 / 50.007).
- `$213F` bit 4 reads 1 on a PAL machine.
- The region lives on `Bus`, not in `Ppu` or `Apu`, because `Machine::reset` (frozen `src/machine.rs`)
  replaces `bus.ppu` and `bus.apu` with `Ppu::new()` / `Apu::new()` and keeps the rest of `Bus`. The PPU
  and the APU accumulator are therefore handed the region by `Bus` when it ticks them, so a reset keeps the
  region with no edit to `machine.rs` (`reset_keeps_the_region`).
- v1's notice `PAL cartridge, NTSC timing` is shown only when the user forces NTSC on a PAL header; a PAL
  cartridge on `auto` shows `PAL 50 Hz` once when it opens.

### 3.2 The field

`Ppu::field` toggles at V=0 every frame (fullsnes "H=1, V=0 toggle interlace FIELD flag" — the source
puts no interlace condition on the toggle). When SETINI bit 0 was set at V=0 and the field is 0, the frame
has the extra line 262 (NTSC) / 312 (PAL).

The short NTSC line and the long PAL line (§2) are **not** built here: v1 deliberately models every line
as 1364 clocks of 341 uniform dots (`docs/DESIGN.md` §2.1) and moving that changes the CPU/PPU phase of
every NTSC title. It is owner question Q2.

### 3.3 The picture

- The PPU's frame buffer is allocated once at the largest size, `MAX_WIDTH × MAX_HEIGHT` = 512 × 478
  (239 lines × 2 fields), and `Ppu::frame()` returns the slice for the current frame's size, with
  `Ppu::frame_size() -> (usize, usize)`. Nothing is allocated per frame (`jobs/COMMON-LANE-RULES.md`,
  "No allocation on the frame path").
- **Width.** A line is 512 wide when BGMODE is 5 or 6 or SETINI bit 3 is set; main and sub screen are
  interleaved, sub on even columns, main on odd (snes.nesdev.org, SETINI). In modes 5/6 each BG layer is
  fetched at double horizontal resolution (16-pixel-wide characters, BGMODE table). The frame is 512 wide
  if any of its lines is; a 256-wide line in such a frame is written with each pixel doubled.
  (Decision, not hardware: the TV has no frame width. Pinned by `mixed_width_frame_doubles_the_256_lines`.)
  The backdrop of both halves is colour 0 (fullsnes "Hires Notes"); window edges and OBJ X stay in
  full pixels (same).
- **Height.** 224 or 239 lines from SETINI bit 2 sampled at V=0; overscan also moves V-blank to V=240
  (snes.nesdev.org SETINI; fullsnes "V=225/240 Begin of Vblank"). With interlace the frame is 448 or 478
  rows, **woven**: a field writes rows `2y + field` and the other field's rows keep the previous field's
  pixels. In modes 5/6 the BG fetch uses row `2y + field` (double vertical resolution); OBJ rows use it
  when SETINI bit 1 is set; otherwise both fields draw the same rows. Weave is a presentation decision,
  not hardware (a TV shows one field at a time); pinned by `interlace_weaves_two_fields`.
- **A frame that uses none of the above is 256 × 224, word for word what v1 drew.** This is the
  invariant that keeps the population still (§5).
- The frame checksum is `Machine::run_frame`'s existing fold over `ppu.frame()` (`src/machine.rs`), so a
  256 × 224 frame folds exactly the same words as v1 and a 512 × 448 frame folds its 229 376.

### 3.4 Timing and determinism

Same cartridge, same region, same keys → same frames: region is fixed at power-on and saved in the state;
the field is saved already (`docs/DESIGN.md` §9.2 row `Ppu: hv_read, field`). Nothing here reads a
clock. Rewind (11), run-ahead (16), TAS (13) and cheats (12) all go through the save state and the
frame loop, so they inherit the region and the frame size; a movie header records the region (13 owns
that line). Proof: `pal_frames_are_deterministic` (two runs of 600 PAL frames, same checksum) and
`state_round_trip_keeps_region_and_field` (save, load into a fresh machine, same next-frame checksum).

### 3.5 Front end

- **Config:** NEW key `region = "auto" | "ntsc" | "pal"`, default `auto`, written only when not default
  (`docs/DESIGN.md` §10.4's rule). **Menu:** `Emulation > Region < auto | NTSC | PAL >`, tagged
  `(next open)` — the region is fixed at power-on (§3.1), and snes-rust powers a cartridge on only when it
  opens it (`docs/DESIGN.md` §10.3's Game rows have Reset, not a power cycle), so the row applies the next
  time a cartridge is opened. No hotkey.
- **Bar:** the `target` field shows `50.01 fps target` on PAL (today it is the constant `FPS`,
  `src/status_bar.rs` `BarState::target_fps`). The bar shows `PAL` as a word after the title while a PAL
  machine runs, and nothing on NTSC. The notices are §3.1's.
- **Window and picture area.** The window keeps `docs/DESIGN.md` §10.2's sizes (256 × 224 per scale step)
  on NTSC; on PAL the picture area is `256·scale × 239·scale`. A frame of another size is drawn into the
  area: a 512 × 448 frame at scale 2 is 1:1, at scale 1 it is halved; a 239-line frame in an NTSC area is
  scaled to fit (`integer_scale` off) or centred and cropped top and bottom by 7/8 rows (`integer_scale`
  on). Pure function `display::frame_rect(frame_w, frame_h, area)`, tested.
- `rgba` (`src/main.rs:243`) and the texture are allocated at 512 × 478 once and uploaded at the frame's
  size; screenshots and thumbnails are written at the frame's own size (`screenshot.rs` takes the
  geometry from the caller, `docs/DESIGN.md` §10.1).
- `System::console_name` returns `"Super Nintendo (PAL)"` on a PAL machine.

### 3.6 Save state

New fields: `Bus::region` (`u8`), the frame size (two `u16`). `STATE_VERSION` bumps by one with a change-log
line (`docs/DESIGN.md` §9: *"any change to a field of §9.2 bumps `STATE_VERSION` by one"*). The woven
buffer is not saved (§9.1: *"`Ppu::frame` … `run_frame` rewrites every pixel of it before the state can
be observed"*); after a load into an interlaced frame the first field is drawn over a black other half —
pinned by `load_into_interlace_starts_from_black`.

### 3.7 Frozen surface — this issue changes it, deliberately

- `src/lib.rs`: **additive constants** `MAX_WIDTH = 512`, `MAX_HEIGHT = 478`, `PAL_MASTER_CLOCK_HZ =
  21_281_370`, `PAL_LINES_PER_FRAME = 312`, `PAL_FPS = 50.006_978_91` (fullsnes "SNES Timing Oscillators");
  plus a `pub mod region;` line if §3.1 takes a new file. No existing constant changes value: `WIDTH`,
  `HEIGHT`, `FRAME_PIXELS` keep meaning "the base NTSC picture" so every v1 test that names them still
  holds.
- `src/system.rs`: two **delegation bodies** change, no signature: `frame()` returns
  `Frame::new(w, h, …)` from `Ppu::frame_size()` instead of `crate::WIDTH, crate::HEIGHT`, and
  `console_name()` returns the PAL string on PAL. One **additive** method with a default body,
  `fn fps(&self) -> f64 { crate::FPS }`, for the pacer and the bar (`docs/DESIGN.md` §2.8: *"a v2 lands
  them as additions with a default body where possible"*). Justification: `Frame` already carries
  `width`/`height` (`src/system.rs:12`), so the trait was shaped for this; only its body assumed 256 × 224.
- `src/machine.rs`: the doc comment on `frame()` ("57 344 BGR555 words") changes; no code.
- `src/ppu/regs.rs`: **no change** — `setini` is already a field.
- `src/addr.rs`: no change.

## 4. What we do not build

- The short NTSC / long PAL scanline (§3.2; owner Q2).
- A deinterlacer other than weave, a "bob" option, or field-rate (59.94 fields/s) presentation.
- Blur of hi-res columns to imitate composite video (fullsnes "Hires Appearance" describes it; that is
  16's CRT shader, not the machine).
- The *"topmost lines also jump left/right on PAL consoles"* glitch (fullsnes "Hires Appearance").
- 50 Hz-to-60 Hz frame conversion: a PAL cartridge paces at 50.007 fps on a 60 Hz display.
- EXTBG (SETINI bit 6) and external sync (bit 7) — not in `SPEC.md` §3.
- Any per-title region table: the region is the header's or the user's.

## 5. Acceptance

1. `cargo test --release` green, including every test in §6.
2. A synthesized cartridge that never touches SETINI or BGMODE 5/6 produces the same per-frame checksum
   sequence for 600 frames before and after this change (`v1_picture_is_unchanged`).
3. Hand-built mode-5 image: the frame is 512 × 224 and a 1-pixel-wide BG column appears in exactly one
   output column (`mode5_is_512_wide`).
4. Hand-built interlace image (mode 5, SETINI = `$01`): two consecutive frames are 512 × 448 and rows
   `2y` and `2y+1` differ where the BG data differs (`interlace_weaves_two_fields`).
5. `$213F` bit 7 alternates 0, 1, 0 over three frames; bit 4 is 1 only on PAL
   (`stat78_field_and_region_bits`).
6. PAL: 600 frames run in `600 × 425 568` master clocks, and the APU produced `600 × 32 000 / 50.00697891`
   stereo frames ± 1 (`pal_frame_and_audio_rates`).
7. **Population.** The headless run (`--frames 600`) gains a probe line naming whether the run ever drew a
   512-wide, 239-line or interlaced frame. The sweep is re-run; every row whose probe says "never" keeps
   its checksum byte for byte. Every row whose probe says "yes" is listed in the implementer's report with
   old and new checksum and colour count, and no verdict gets worse (`ok` stays `ok`). The coordinator
   writes the new values into `docs/COMPAT-snes.md`. Expected among them (`UNVERIFIED:` until measured):
   `Jurassic Park`, named by snes.nesdev.org as a pseudo-hires user.
8. The field toggle is the one change that can move a never-hires row (a cartridge that reads `$213F`
   bit 7). Any such row is listed separately with the frame at which its checksum first differs.
9. `config.toml` written by `331da81` loads unchanged; `region` is absent from a default file
   (`default_config_has_no_region_line`).

## 6. Tests to write

`tests/ppu.rs`: `v1_picture_is_unchanged`, `mode5_is_512_wide`, `pseudo_hires_interleaves_sub_then_main`,
`mixed_width_frame_doubles_the_256_lines`, `hires_backdrop_is_colour_zero`, `overscan_is_239_lines`,
`overscan_moves_vblank_to_240`, `interlace_weaves_two_fields`, `interlace_is_sampled_at_line_zero`,
`interlace_mode1_fields_are_identical`, `obj_interlace_halves_sprite_rows`,
`load_into_interlace_starts_from_black`. `tests/timing.rs`: `stat78_field_and_region_bits`,
`interlace_adds_line_262_in_field_0`, `pal_frame_and_audio_rates`, `pal_frames_are_deterministic`,
`reset_keeps_the_region`.
`tests/state.rs`: `state_round_trip_keeps_region_and_field`. `tests/display.rs`:
`frame_rect_fits_512x448_at_scale_2`, `frame_rect_crops_239_in_ntsc_area`. `tests/config.rs`:
`region_key_round_trips`, `default_config_has_no_region_line`. All images are built in code
(`SPEC.md` §4: *"Tests build their own images in code."*).

## 7. Risks and open questions for the owner

- **Q1. Weave.** A woven 448-line frame shows combing on motion. Default: weave (deterministic, one frame
  = one checksum). Alternative: present each field line-doubled at 224 (bob).
- **Q2. Short/long lines.** Build the 1360-clock NTSC line 240 in non-interlaced field 1 and the 1368-clock
  PAL line 311? Default: **no** in this issue — it changes the CPU/PPU phase every other frame for every
  NTSC title and would move rows this issue otherwise keeps still. A follow-up can add it with its own
  sweep.
- **Q3. 239 lines on an NTSC window.** Default: scale-to-fit, or centre-crop under `integer_scale`.
- **Q4. Field toggle when interlace is off.** The source puts no condition on it, so it is built; it can
  move a row (acceptance 8). Accept, or gate it on SETINI bit 0?
- **Risk:** this touches the frozen surface (§3.7). The coordinator lands the `lib.rs`/`system.rs` lines
  once on `main` before the issue's branch starts (`jobs/COMMON-LANE-RULES.md`, "The frozen surface").
- **Risk:** the PPU's line pipeline (`src/ppu/colour.rs:273-288`) writes 256 words per line into a
  256-wide frame; every writer of `ppu.frame` changes. A missed one shows as acceptance 2 failing.
- **Prerequisite for one test: the v1 save state.** `Machine::encode_state` (`src/machine.rs:142`)
  writes only `frames`, `checksum` and `last_frame_checksum`; measured on `29e62c9`, `cargo test --release
  --test state -- --ignored` fails `every_device_round_trips` (`tests/state.rs:284`, a WRAM byte `$5A`
  reads back `$00`). §3.6's new fields are written by the device `save_state`s, but
  `state_round_trip_keeps_region_and_field` cannot pass until `encode_state` calls them — a frozen-file
  fix the coordinator owns, not part of this issue.

Size: L
Depends on: none to build; `state_round_trip_keeps_region_and_field` waits for the v1 save-state defect
