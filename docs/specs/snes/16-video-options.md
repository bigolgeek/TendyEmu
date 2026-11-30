# 16. Video options: CRT shader, run-ahead, WAV/AVI recording

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/COMPAT-snes.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md`, `docs/SGB-SOUND.md` and `jobs/…` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** none for 16a (CRT) and 16c (recording); the v1 save-state defect for 16b (run-ahead, §3.2) · **Size:** L (three slices: 16a S/M, 16b M, 16c M)
**Library rows:** 0 — all three are front-end features that read the machine; no row of
`docs/COMPAT-snes.md` may change (§5).

## 1. Why

`SPEC.md` §3, out of scope for v1, ends with exactly these three: *"… MSU-1 audio, CRT shader, run-ahead,
WAV/AVI recording."* `docs/DESIGN.md` §10.2 noted the look v1 chose instead: *"v1 draws square pixels at
1:1 … A 4:3 stretch is a CRT-era nicety on the v2 list, not a v1 behaviour."* They share a file because
each is a window-side pass over the frame the machine already produces; they are built and merged as three
slices.

## 2. What the hardware does

None of the three is console hardware. The facts each rests on:

- **The frame and the sound the window gets.** `System::frame()` is 256 × 224 BGR555 words
  (`src/system.rs`, *"One frame as the front end consumes it: 256 x 224 BGR555 words, top-left first"*),
  turned into RGBA once per frame by `picture::bgr555_to_rgba` (`docs/DESIGN.md` §10.6);
  `System::drain_audio` hands out *"Interleaved stereo f32 at 32 kHz"* (`src/machine.rs`,
  `drain_audio`), and volume and mute are applied after it, in the front end (`docs/DESIGN.md` §10.6:
  *"mute and volume stay in the front end's ring … because they are the amplifier's gain and not the
  machine's"*). The frame rate is `FPS = MASTER_CLOCK_HZ / MASTER_TICKS_PER_FRAME`, 21 477 272 / 357 368
  (`src/lib.rs`; `docs/DESIGN.md` §2.1, *"`FPS` is derived, not quoted"*).
- **Captures never include the window.** `docs/spec-menu-status-bar.md` B4: *"Screenshot … PNG of the …
  RGBA buffer, not the window. Bar cannot appear"*, and the AVI path gets *"copies of the converter
  output … not the window"*; gb-rust keeps an unfiltered buffer for the same reason
  (`src/filter.rs`: *"the caller keeps the unfiltered RGBA beside the display buffer,
  which is what makes `--screenshot` and the F6 key immune to the filter row"*).
- **The save state is incomplete today** — it matters to run-ahead only. `Machine::encode_state`
  (`src/machine.rs:142`) writes `frames`, `checksum`, `last_frame_checksum` and nothing else; measured on
  `29e62c9`, `cargo test --release --test state -- --ignored` fails `every_device_round_trips` at
  `tests/state.rs:284` (a WRAM byte `$5A` reads back `$00`).
- **The siblings already have all three** (read-only, the owner's own projects; `SPEC.md` §4: *"The front
  end is taken from `gb-rust` (which took it from `nes-rust`)"*):
  - CRT: nes-rust's `src/crt.rs` (*"the parameters of the scanline/mask filter, and a CPU
    reference of the per-pixel weight the fragment shader computes"*; `CrtParams::KEYS` = `crt`,
    `crt_scanline_strength`, `crt_mask`, `crt_mask_strength`, `crt_curvature`, `crt_bloom`; `Mask::{None,
    Aperture, Slot}`) and `src/shader.rs` (*"The CRT filter's GLSL … No window code here, so the source and
    its uniforms are unit-tested on the host; `main.rs` hands them to a macroquad material"*); the material
    is loaded with a fallback when GL refuses it (`src/main.rs:1884-1890`, `load_crt_material`).
  - Run-ahead: nes-rust's `src/runahead.rs` (*"show the picture `k` frames into the future while
    the machine stays on the committed frame"*; *"a `save_state()` before them, a `load_state` after
    them"*; the committed frame's samples are kept and the speculation's discarded).
  - WAV: gb-rust's `src/record.rs` (*"the canonical 44-byte RIFF header over 16-bit signed PCM"*,
    streamed with *"its header's two length fields patched in at the end"*, `MAX_SECONDS = 600`, `F9`).
  - AVI: nes-rust's `src/avi.rs` (*"RIFF AVI 1.0 … with one uncompressed 24-bit `vids` stream and
    one 16-bit PCM `auds` stream"*, `idx1`, `RIFF_LIMIT = 1 << 30`, a frame past the cap *"is refused"* and
    the file still closes valid; the frame rate is an exact rational).

## 3. What we build

### 3.1 Slice 16a — CRT shader

Copy nes-rust's `src/crt.rs` and `src/shader.rs` to `src/crt.rs` and `src/shader.rs`; change the frame size
constants to the SNES picture (256 × 224) so the *"reference presentation"* (nes-rust: *"two output rows per
scanline and two output columns per console pixel"*) is 512 × 448. With `09-interlace-pal.md` landed, the
scanline period follows the frame's *field* line count (224 or 239), so a woven 448-row frame gets the same
pattern as a 224-row one. The pass draws the picture texture through the material into the picture area;
the bar, the drawer and every capture use the unfiltered `rgba`. If the GL driver refuses the shader, the
picture draws plain and the notice `CRT shader unavailable` shows once (nes-rust's fallback).

### 3.2 Slice 16b — run-ahead

Port nes-rust's `src/runahead.rs` to `src/runahead.rs`, over `System`: for each displayed frame with `k > 0`:
run the committed frame; drain its audio into the staging buffer (it is the frame's sound); `save_state`;
run `k` more frames with the same input held; convert *that* frame to `rgba` (the picture shown); drain and
discard their audio; `load_state`. `k = 0` is today's loop exactly. Rules (nes-rust's, restated): the bar's
frame counter, the movie recorder (13), the rewind ring (11) and the battery autosave see only committed
frames; run-ahead is off while the debugger (14) has the panel open or breakpoints armed (a breakpoint inside
a speculative frame would stop the wrong timeline). Needs the full save state: on today's state the
`load_state` would put back three counters and leave the machine `k` frames ahead.

### 3.3 Slice 16c — WAV/AVI recording

`F9` starts and stops a capture of the kind `Video > Record` names (gb-rust's key and row,
`src/menu.rs:840-843`: *"What F9 writes beside config.toml"*):

- **WAV:** gb-rust's writer (`record::wav_header`, `pcm16`, streamed, header patched at stop), at **32 000 Hz
  stereo**, fed the machine's drained samples **before** volume and mute — the console's sound, so a muted
  session still records and the file does not depend on the sound card's rate.
- **AVI:** nes-rust's `AviWriter` with the video stream at the frame's size and the exact frame-rate rational
  `MASTER_CLOCK_HZ / MASTER_TICKS_PER_FRAME` (and 09's PAL pair when it lands), audio as the WAV. A frame of a
  different size from the first (09's 512 × 448) is scaled nearest-neighbour to the first frame's size and
  counted; the stop notice says how many were scaled. At `RIFF_LIMIT` the capture stops itself and the file
  closes valid (nes-rust's rule); at 256 × 224 × 3 bytes a frame and 60.1 frames a second that is about
  100 s.
- Files go beside `config.toml` as `<rom stem>-<n>.wav` / `.avi`, `n` the next free index (gb-rust
  `record::next_index`). An existing file is never overwritten.

### 3.4 Determinism

None of the three writes the machine. The CRT shader reads the texture; recording reads the frame and the
drained samples after the frame ran; run-ahead runs speculative frames and then restores the committed state.
Proofs: `crt_never_reaches_captures` (a screenshot with the shader on equals one with it off, byte for
byte); `recording_does_not_change_the_checksum` (600 frames recording vs not: same checksum sequence);
`wav_length_matches_the_frames` (600 frames → `600 × 32000 / FPS` stereo frames ± 1 in the file's `data`
chunk); and for 16b `run_ahead_leaves_committed_frames_identical` (600 frames at `k = 2` vs `k = 0`: the same
committed checksum after every frame, the same drained audio) and `run_ahead_picture_is_k_frames_ahead` (the
shown frame at `t` equals the `k = 0` frame at `t + k` while the input is constant).

### 3.5 Front end

| feature | key | menu row | config key | bar |
|---|---|---|---|---|
| CRT | — | `Video > CRT shader < off \| on >`, then `Scanlines`, `Mask < none \| aperture \| slot >`, `Mask strength`, `Curvature`, `Bloom` (each `< 0-100 % >`, shown only while the shader is on) | nes-rust's six `crt*` keys, one row each; `crt = false` default | — (the picture is the signal) |
| run-ahead | — | `Emulation > Run-ahead < 0 \| 1 \| 2 \| 3 \| 4 >` (live; `(locked)` while the debugger holds the machine) | `run_ahead = 0` (nes-rust's key and range, `docs/spec-menu-status-bar.md` A3 E05) | `RA n` after the title while `n > 0` |
| recording | `F9` | `Video > Record < off \| WAV \| AVI >`; `Game > Record (F9)` / `Stop recording` | `record = "off"` (gb-rust's key; values `off`, `wav`, `avi`) | `WAV` or `AVI` (red) while capturing; stop notice names the file |

`F9` is free (`docs/DESIGN.md` §10.5: *"`F2`, `F3`, `F4`, `F8`, `F9` and `H` stay free"*); with `record =
"off"` it shows the notice `Video > Record is off` (gb-rust: *"Nothing is captured, and `F9` says so rather
than starting an empty file"*). The shader applies curvature and bloom on the GPU (nes-rust
`src/shader.rs`: *"The warp is the GLSL form of [`crate::crt::curve`] … and the glow is four neighbour taps
of the same texture"*), while the CPU reference covers only the scanline and mask terms (nes-rust
`src/crt.rs`: curvature and bloom *"are parameters here … and [`crt_weight`] deliberately ignores them"*), so
their tests are the shader-text tests, not pixel values. Every new
key is written only when not default; a `config.toml` from `331da81` loads unchanged.

### 3.6 Where it lives, and the frozen surface

- NEW `src/crt.rs`, `src/shader.rs`, `src/runahead.rs`, `src/record.rs` (WAV), `src/avi.rs`; `src/main.rs`
  wiring (the material, the loop, `F9`); `src/config.rs`, `src/settings.rs`, `src/menu.rs`,
  `src/status_bar.rs`.
- **Frozen surface:** five additive `pub mod` lines in `src/lib.rs`. `src/system.rs`, `src/machine.rs`,
  `src/addr.rs`, `src/ppu/regs.rs`: **no change** — run-ahead uses `save_state`, `load_state`, `frame`,
  `drain_audio`, which the trait already has; recording and the shader only read.
- No new crate: the material is macroquad's (`load_material`, `ShaderSource::Glsl`); the encoders are
  hand-written, as the siblings' are (`SPEC.md` §4: *"A new dependency is a decision, not a convenience"*).

## 4. What we do not build

- No NTSC composite filter, no HQx/xBR scalers, no 4:3 aspect stretch (not in `SPEC.md` §3's list).
- No second-instance run-ahead or "preemptive frames"; no run-ahead with the debugger active.
- No GIF or MP4 (gb-rust has them; `SPEC.md` §3 says WAV/AVI), no compressed AVI codec, no OpenDML (>1 GiB)
  AVI, no capture of the window, the bar or the shader.
- No `--record-avi` CLI flag; recording is the window's.

## 5. Acceptance

1. `cargo test --release` green, including §6; fmt, clippy clean.
2. 16a: `crt_weight_matches_nes_rust_reference` (the ported CPU reference gives nes-rust's pinned values at
   the reference presentation's crest and trough), `shader_source_declares_every_uniform`,
   `crt_never_reaches_captures`.
3. 16b: `run_ahead_leaves_committed_frames_identical`, `run_ahead_picture_is_k_frames_ahead`,
   `run_ahead_zero_is_the_plain_loop`.
4. 16c: `wav_header_is_44_bytes_and_patched`, `wav_length_matches_the_frames`,
   `avi_header_rate_is_exact` (`dwRate/dwScale` = 21 477 272 / 357 368), `avi_closes_valid_at_the_cap`,
   `recording_does_not_change_the_checksum`, `record_never_overwrites`.
5. **Population: no row changes.** None of the three runs in `--frames` (`headless_has_no_video_options`);
   the sweep is not re-run.
6. Live checks (owner's eye and ear): the CRT shader shows scanlines at scale 2-4 and the bar stays sharp;
   run-ahead 2 makes a jump feel earlier and the game plays the same; `F9` with `avi` writes a file a player
   opens, at the game's speed, with sound.

## 6. Tests to write

`src/crt.rs`/`src/shader.rs`: the nes-rust unit tests, ported with the SNES geometry;
`crt_weight_matches_nes_rust_reference`, `shader_source_declares_every_uniform`. `tests/runahead.rs`:
`run_ahead_leaves_committed_frames_identical`, `run_ahead_picture_is_k_frames_ahead`,
`run_ahead_zero_is_the_plain_loop`, `run_ahead_off_while_breakpoints_armed`. `tests/record.rs`:
`wav_header_is_44_bytes_and_patched`, `wav_length_matches_the_frames`, `wav_ignores_mute_and_volume`,
`avi_header_rate_is_exact`, `avi_closes_valid_at_the_cap`, `avi_scales_a_different_size_frame`,
`recording_does_not_change_the_checksum`, `record_never_overwrites`. `tests/front_end.rs`:
`crt_never_reaches_captures`, `headless_has_no_video_options`. `tests/config.rs`: `crt_keys_round_trip`,
`run_ahead_key_round_trips`, `record_key_round_trips`.

## 7. Risks and open questions for the owner

- **Blocking for 16b: the v1 save state** (§2). 16a and 16c ship without it.
- **Q1. What WAV/AVI record.** Default: the console's 32 kHz output before volume/mute. Alternative: what the
  speakers play (after volume, at the card's rate).
- **Q2. AVI size changes** (with 09): default scale-to-first-frame. Alternatives: always capture at
  512 × 448, or stop the capture when the size changes.
- **Q3. AVI 1 GiB cap** ≈ 100 s at 256 × 224. Default: nes-rust's cap and self-stop. OpenDML is the way past
  it and is larger work.
- **Q4. Run-ahead cost.** `k + 1` frames plus one ~235 KiB encode and decode per displayed frame; at `k = 4`
  that is five frames' work per 16.6 ms. The implementer reports the measured headroom on the owner's machine.
- **Risk:** the GL material is the first shader in snes-rust; the fallback path (plain draw + notice) is what
  keeps a machine without GL 3 working.

Size: L
Depends on: none (16a, 16c); the v1 save-state defect, full `Machine::encode_state`/`decode_state` (16b)
