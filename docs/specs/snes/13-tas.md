# 13. Input movies: playback, recording and rerecording (TAS)

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/COMPAT-snes.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md`, `docs/SGB-SOUND.md` and `jobs/…` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** none for slice 13a (play, record from power-on, frame advance); the v1 save-state defect for slice 13b (rerecording, §3.4) · **Size:** L
**Library rows:** 0 — no row may change: a movie is an input source, and the sweep plays none (§5).

## 1. Why

`SPEC.md` §3, out of scope for v1: *"cheats, movie/TAS playback and recording, memory viewer/debugger"*,
and the last item of the v2 order: *"v2, in this rough order: coprocessors one at a time …, interlace,
second pad, rewind, TAS."* `SPEC.md` §2's determinism row is what makes a movie possible at all: *"Same
cartridge, same keys, same sequence of frames: pixel-identical picture and bit-identical audio. No
wall-clock in the emulated machine."*

A movie is that promise written to a file: the input of every frame, from power-on, so the same run can be
watched again, shared, and — for a tool-assisted run — built a frame at a time with retries.

## 2. What the hardware does

Nothing new: the console reads its pads at the auto-read in the first V-blank line and by manual reads
(fullsnes "SNES Controllers I/O Ports - Automatic Reading": *"This begins between H=32.5 and H=95.5 of the
first V-Blank scanline, and ends 4224 master cycles later"*). The facts this spec rests on are the
emulator's:

- **Input enters once per frame.** The front end calls `System::set_buttons` before `run_frame`
  (`src/main.rs:806` builds the frame's `Buttons` with `keys_held`, `:295` hands them to
  `self.machine.set_buttons(pad)`); `Joypad::pressed` is what every auto-read and manual read
  of that frame sees (`src/joypad.rs`, `begin_auto_read`, `read_manual`). So "the input of frame *n*" is
  one well-defined value — one `Buttons`, or with `10-peripherals.md` one `Input`.
- **Power-on is deterministic.** `Machine::new` zeroes WRAM (`src/bus.rs:243`, `Box::new([0;
  WRAM_SIZE])`) and every device starts at its §4.5 value (`docs/DESIGN.md` §4.5); no random seed exists.
  `--frames 600` twice gives the same checksum (`SPEC.md` §5 item 5; the sweep's determinism claim,
  `docs/COMPAT-snes.md` "checksum" column).
- **A reset is an input.** `System::reset` (`src/system.rs`) is Game > Reset; a movie must carry it, at
  the frame it happened.
- **The save state is incomplete today.** `Machine::encode_state` (`src/machine.rs:142`) writes only
  `frames`, `checksum`, `last_frame_checksum`; measured on `29e62c9`, `cargo test --release --test state
  -- --ignored` fails `every_device_round_trips` at `tests/state.rs:284` (a WRAM byte `$5A` reads back
  `$00`). Anything that resumes a movie from a state — rerecording — waits for that fix (§3.4). Playing
  and recording from power-on do not touch the state at all.
- **The sibling already has movies.** nes-rust's `src/movie.rs` (read-only, the owner's own
  project; `SPEC.md` §4: *"The front end is taken from `gb-rust` (which took it from `nes-rust`)"*): FM2 text, *"header lines ("key
  value") followed by one line per frame, `|c|RLDUTSBA|RLDUTSBA||`, where `c` is the frame's command bits
  (bit 0 = soft reset, bit 1 = power cycle)"*; `Player::apply` (`movie.rs:716`), `Recorder::record`
  (`:797`), `rerecordCount` (`RERECORD_COUNT_KEY`, `:112`), `guid` (`:116`), a `StateAnchor` that ties a
  save state to a movie frame (`:753`) and `Recorder::truncate_to_anchor` (`:858`). gb-rust has no movie.

No permitted document describes a third-party SNES movie format, so this spec defines its own text format
in the FM2 shape and imports nothing (§4).

## 3. What we build

### 3.1 The file — `<rom stem>.snesmov`, UTF-8 text

```
snesmov 1
rom_title "<header title>"
rom_crc32 0123abcd
region ntsc                  # from 09-interlace-pal.md; "ntsc" until it lands
port1 pad                    # from 10-peripherals.md; "pad" / "none" until it lands
port2 none
start power-on
guid 6c1f0d2e-…              # random at record start; identifies the take
rerecords 0
cheat "DD32-6DAD"            # 12-cheats.md: every enabled code, one line each; none until it lands
frames 1234
final_checksum 9e3779b97f4a7c15
|0|B...........|............|
|1|............|............|
```

- One line per machine frame after the header. Field 1 is the command: `0` none, `1` reset before this
  frame, `2` power cycle before this frame (nes-rust's bits). Then one field per port. A pad is 12
  characters in `Buttons` bit order (`src/joypad.rs`: *"bit 15 is B (first out), bit 4 is R"*) — `B Y s S
  U D L R A X l r`, any non-`.` character pressed, `.` released. With 10's devices: a multitap field is
  four pad fields joined by `,`; a mouse is `dx,dy,LR`; a scope is `x,y,FCTP` plus `o` when off the
  picture.
- `final_checksum` is `System::frame_checksum()` after the last frame — the machine's running FNV fold
  (`src/machine.rs`, `run_frame`). It is what makes a movie checkable from disk (§5).

### 3.2 Playback

`movie::Player::apply(&mut dyn System) -> Result<bool, MovieError>` (nes-rust's shape): before frame *n*
it applies the command (reset / power cycle) and the input of line *n*, and the user's keys and pads are
ignored. At the last line playback stops with the notice `movie ended, frame N` and, when the header has
`final_checksum`, either `movie verified` or `movie desync: checksum` (an error chip). A movie whose
`rom_crc32` differs from the open cartridge is refused before frame 0 (`movie is for <title>`); a header
whose `region`, `port1`/`port2` or `cheat` lines differ from the session is applied for the movie's
length (the session's own settings come back when it ends) — the machine must be the one that was
recorded. Playback always starts from power-on: the session is rebuilt from the cartridge file with
`Session::open` (`src/main.rs:262`, the same path that opens a ROM), which constructs a fresh
`Machine::new`.

### 3.3 Recording (slice 13a)

`F10` starts a recording: the session is rebuilt from the cartridge file (power-on, as in §3.2), the
header is written from the session, and each
frame's committed input is appended *after* the input is set and *before* `run_frame`, so the line *n* is
exactly what frame *n* saw. `F10` again stops and writes `<rom stem>.snesmov` atomically (`save::write_atomic`,
`src/save.rs:60`) with `frames` and `final_checksum`. An existing file is not overwritten: the take
goes to `<rom stem>-2.snesmov`, `-3`, … `R` while recording records a `1` command. Command `2` (power
cycle) is part of the format so a later in-session power cycle has a place; v2 has no such action
(`docs/DESIGN.md` §10.3's Game rows have Reset only), so a v2 recording never writes it. **Frame advance:** with the game paused (`P`), the backtick key runs exactly one frame
(nes-rust's `` ` `` "Step one frame (paused)", `docs/spec-menu-status-bar.md` A3 row E03); recording
captures it like any frame.

### 3.4 Rerecording (slice 13b — needs the full save state)

While recording:

- `F5` writes the slot state as today plus a sidecar `<slot>.anchor` with the take's `guid` and the frame
  number (nes-rust `StateAnchor::to_text`/`parse`).
- `F7` on a slot whose anchor names this take truncates the movie to the anchor's frame, loads the state,
  increments `rerecords`, and recording continues (nes-rust `Recorder::truncate_to_anchor`). A slot with no
  anchor or another take's anchor is refused (`state is not from this movie`).
- `F8` rewind (11) truncates the movie to the restored snapshot's frame and increments `rerecords`.

### 3.5 Determinism

The movie reproduces the run because everything the machine sees is in the file: the cartridge (by CRC),
the region, the port devices, the cheat list, power-on, and one input per frame. Nothing reads the window,
the pacer or the clock. Run-ahead (16) records only the committed frame's input; fast-forward changes how
fast frames run, not which frames run. Audio is bit-identical at the same `set_sample_rate`; the picture
does not depend on it. Proofs: `recorded_movie_replays_to_the_same_checksum` (a scripted 600-frame input
list with a reset at 300, recorded, played back headless: `final_checksum` matches) and, for 13b,
`rerecord_then_replay_equals_the_truncated_take`.

### 3.6 Front end

- **Keys:** `F10` record/stop; backtick frame advance while paused. Both free in snes-rust today
  (`src/main.rs:645-797` binds `F1 F5 F6 F7 F11 P R M Esc Tab`; `docs/DESIGN.md` §10.5).
- **Menu:** `Game > Movie >` level: `Record (F10)` / `Stop recording`, `Play...` (an `rfd` picker with a
  `.snesmov` filter, `src/file_pick.rs`), `Stop playback`. While a movie records or plays, the rows that
  change the machine — Region (09), Ports (10), Cheats (12) — are `(locked)`, GRAY with the footer reason
  (*"Locked while a movie is recording. Stop it in Game > Movie first."*,
  `docs/spec-menu-status-bar.md` A7.18).
- **Bar:** `REC` (green) while recording, `PLAY` (skyblue) while playing — the words and colours
  `docs/spec-menu-status-bar.md` B3.2 names; while recording with rerecords, `REC 12`. The frame counter
  is the movie's frame.
- **CLI:** `--movie FILE` plays a movie from power-on; with `--frames N` it plays headless and prints the
  checksum, so a test or the owner can check a movie without a window. No config key: a movie is a file,
  not a setting.
- Opening another ROM while recording asks first (*"Stop recording and save …?"*, default Yes —
  `docs/spec-menu-status-bar.md` A5, Q3).

### 3.7 Where it lives, and the frozen surface

- NEW `src/movie.rs` (format, `Player`, `Recorder`, anchor; no window type); `src/launch.rs` (`--movie`);
  `src/main.rs` wiring; `src/menu.rs`/`src/settings.rs` (the level, the locks); `src/status_bar.rs`.
- **Frozen surface:** one additive line in `src/lib.rs`, `pub mod movie;`. `src/system.rs`: **no change**
  — playback uses `set_buttons`, `reset`, `frame_checksum`, `save_state`/`load_state`, all already in the
  trait (and 10's `set_input` when it lands). `src/machine.rs`, `src/addr.rs`, `src/ppu/regs.rs`: no
  change.

## 4. What we do not build

- No import or export of other emulators' movie formats (no permitted document describes them; nes-rust's
  BK2 import is out of scope here).
- No piano-roll or TAS editor, no greenzone, no input display beyond the bar's word — nes-rust's
  `tasedit.rs` is not ported.
- No lag counter: the bar's `lag` field stays v1's constant 0 (`src/status_bar.rs`, *"Always 0: a SNES has
  no lag frames in v1"*). Owner question Q3.
- No movie that starts from a save state (only from power-on); no read-only/read-write mode switch.
- No embedded ROM or save data in the file; the CRC names the cartridge.

## 5. Acceptance

1. `cargo test --release` green, including §6.
2. `recorded_movie_replays_to_the_same_checksum`: record 600 scripted frames with a reset at frame 300 on a
   synthesized cartridge, write the file, play it with `--movie FILE --frames 600` in a fresh process: the
   printed checksum equals `final_checksum`.
3. `movie_text_round_trips`: parse → write gives the same bytes; an unknown header key is kept.
4. `movie_for_another_rom_is_refused`; `movie_header_settings_apply_for_its_length`.
5. `frame_advance_runs_exactly_one_frame`: paused, one backtick press advances `frames()` by 1.
6. 13b: `rerecord_then_replay_equals_the_truncated_take`, `foreign_anchor_is_refused`,
   `rewind_while_recording_truncates_and_counts`.
7. **Population: no row changes** — the sweep passes no `--movie`; `--frames` without `--movie` is
   byte-identical to today (`frames_without_movie_is_unchanged`).
8. Live check: record 30 s with a reset, stop, play — `PLAY` shows, the run repeats, the end notice says
   `movie verified`.

## 6. Tests to write

`src/movie.rs` unit tests: `pad_field_uses_buttons_bit_order`, `command_field_reset_and_power`,
`movie_text_round_trips`, `unknown_header_key_is_kept`, `anchor_text_round_trips`. `tests/movie.rs`:
`recorded_movie_replays_to_the_same_checksum`, `movie_for_another_rom_is_refused`,
`movie_header_settings_apply_for_its_length`, `playback_ignores_live_keys`,
`frame_advance_runs_exactly_one_frame`, `take_does_not_overwrite_an_existing_file`,
`frames_without_movie_is_unchanged`, and for 13b `rerecord_then_replay_equals_the_truncated_take`,
`foreign_anchor_is_refused`, `rewind_while_recording_truncates_and_counts`. `tests/menu.rs`:
`machine_rows_lock_during_a_movie`.

## 7. Risks and open questions for the owner

- **Blocking for 13b: the v1 save state** (§2). Without it `F7` "loads" only three counters, and a
  rerecord would silently desync. 13a ships without it.
- **Q1. Format and extension.** Default: the `.snesmov` text format above, FM2-shaped, versioned
  `snesmov 1`. Alternative: adopt a third-party format — needs a permitted document first.
- **Q2. Header settings that differ.** Default: the movie's region/ports/cheats apply for its length.
  Alternative: refuse a movie whose settings differ from the session.
- **Q3. Lag frames.** A TAS usually wants a lag counter (a frame with no pad read). Not promised by
  `SPEC.md` §3's words; default: not built, the bar keeps `lag 0`.
- **Risk:** a cartridge that reads the pads mid-frame by manual reads sees the same `pressed` for the
  whole frame — true of v1 too, and a movie cannot do better than one input per frame.

Size: L
Depends on: none (13a); the v1 save-state defect, full `Machine::encode_state`/`decode_state` (13b)
