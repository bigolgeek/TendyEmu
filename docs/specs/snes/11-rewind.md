# 11. Rewind

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/COMPAT-snes.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md` and `docs/SGB-SOUND.md` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** the v1 save-state defect (below, §7 — not one of the sixteen) · **Size:** M
**Library rows:** 0 — rewind is a front-end feature; no row of `docs/COMPAT-snes.md` may change (§5).

## 1. Why

`SPEC.md` §2, the v1 front-end row, lists *"save states (5 slots) with a thumbnail, rewind v2"*, and
§3's order line puts it third in v2: *"v2, in this rough order: coprocessors one at a time …, interlace,
second pad, rewind, TAS."* `docs/DESIGN.md` §9.2 explains why v1 has none: *"a plain 8 KiB-SRAM cartridge
encodes to roughly 235 KiB, of which 224 KiB (229 376 bytes) is WRAM, VRAM and APU RAM — which is why 5
slots and no rewind ring is the right v1 shape (SPEC §3 puts rewind in v2)."*

Rewind lets the player hold a key and walk the game back a few seconds, then let go and play on from
there.

## 2. What the hardware does

Nothing: a SNES has no rewind. Every fact this spec rests on is about the emulator.

- **The state is the unit.** `System::save_state` / `System::load_state` (`src/system.rs`) are the only
  way the front end can copy and restore the machine; the session holds the machine as `Box<dyn System>`
  (`src/main.rs:239`).
- **The state is incomplete today — the blocking fact.** `Machine::encode_state` (`src/machine.rs:142`)
  writes the magic, the version, `frames`, `checksum`, `last_frame_checksum` and the trailer, nothing
  else; its own comment says *"each device appends its §9.2 rows as its lane lands"*, and none was
  appended. Every device has a `save_state` (`src/cpu/mod.rs:770`, `src/ppu/mod.rs:558`,
  `src/apu/mod.rs:465`, `src/dma.rs:204`, `src/io.rs:262`, `src/joypad.rs:193`, `src/cart/mod.rs:131`)
  that nothing calls. Measured on `29e62c9`: `cargo test --release --test state -- --ignored` →
  `every_device_round_trips ... FAILED` at `tests/state.rs:284` (`left: 0, right: 90`: a WRAM byte set to
  `$5A` reads `$00` after the round trip). `resume_equals_uninterrupted` passes only because its
  cartridge is a single `NOP` loop (`tests/state.rs:21`). A rewind built on today's state would restore
  three counters and leave the game where it was.
- **The picture is not in the state.** `docs/DESIGN.md` §9.1: *"`Ppu::frame` (57 344 words = 114 688
  bytes) — `run_frame` rewrites every pixel of it before the state can be observed"*. So a loaded state
  does not put its frame on the screen; rewind must carry the picture itself (§3).
- **The sibling already solved it.** gb-rust's `src/rewind.rs` (read-only): *"a byte-budgeted
  ring of [`System::save_state`] snapshots"*, `SNAPSHOT_SPACING = 6` (*"ten snapshots per second of game
  time"*), `BYTE_BUDGET = 128 * 1024 * 1024`, older snapshots optionally stored as *"the difference that
  turns the snapshot after it back into it"* (`Ring::set_delta`, `reverse_patch`), *"The newest snapshot
  is always held whole"*, eviction from the oldest. The key is `F8` held
  (gb-rust `src/main.rs:1596`, `s.rewind.walk_back(is_key_down(KeyCode::F8))`); a held step
  pops one snapshot per displayed frame, *"about six times play speed, backwards. No frame is emulated
  and no audio is produced, so the sample ring drains to silence"* (`main.rs:1031-1036`); the bar's speed
  slot reads `REW` (gb-rust `src/status_bar.rs:69`, test `a_rewind_puts_rew_in_the_speed_slot`).

## 3. What we build

Port gb-rust's `src/rewind.rs` to `src/rewind.rs`, adapted:

1. **Entry = state + picture.** Each snapshot is `System::save_state()` followed by the frame's BGR555
   words as `System::frame()` returned them (with the frame's width and height). Stepping back loads the
   state and shows the stored picture, so the screen moves even though `Ppu::frame` is not in the state.
   `STATE_VERSION` does not move: the picture is rewind's payload, not the state's.
2. **Delta storage on.** A SNES snapshot is ~235 KiB + 112 KiB of picture; 600 of them (60 s at ten a
   second) is ~200 MiB whole, over the budget. Consecutive snapshots differ in a small part of WRAM, VRAM
   and the picture, so the ring stores older entries as reverse patches — gb-rust's Advance path,
   `Ring::set_delta(true)`, unchanged. The size claim is measured, not assumed (§5.4).
3. **Cadence.** One snapshot every `SNAPSHOT_SPACING = 6` machine frames, taken right after `run_frame`
   returns, in the window loop and in no other loop. Between snapshots the loop only counts, so the normal
   frame allocates nothing (gb-rust `rewind.rs` module doc: *"Allocation happens on a snapshot … never per
   frame"*).
4. **Walk back.** While `F8` is held and the drawer is closed: pop the newest entry, `load_state`, show
   its picture; the audio ring is muted on the first held frame and gets no samples while held (gb-rust
   `rewind_step`). On release the machine runs on from the loaded state with the input of the next frame.
   An empty ring leaves the machine where it is.
5. **Ends of a rewind.** `F7` (load state), `R` (reset), opening a ROM and a power cycle clear the
   ring. gb-rust does the same: `s.rewind.clear()` after the `R` key
   (`main.rs:1563`, *"The ring held the timeline before the reset"*), the drawer's Reset (`:1997`) and a
   slot load (`:2068`, *"A loaded state is a different timeline from the one the ring recorded"*); a new
   ROM builds a new session and so a new ring.

### 3.1 Determinism

Rewind never changes what the machine does with a given input; it only chooses which state the next
frame starts from. Proof: `rewind_then_replay_equals_uninterrupted` — run 120 frames of a scripted input
list on a synthesized cartridge that writes WRAM and VRAM every frame, record the checksum at 120; restore
the snapshot taken at frame 60 and replay inputs 61-120; the checksum at 120 is identical. This test can
only pass once the full state lands (§2), which is why that defect is this issue's dependency.

Interaction with the other features, stated here so this file stands alone:

- **Movies (13).** Until 13 lands, `F8` is refused while a movie records or plays (notice `rewind off
  during a movie`). 13 replaces that rule with "truncate and count a rerecord" for recording.
- **Run-ahead (16).** The snapshot is taken from the committed machine, never a speculative one.
- **Cheats (12).** The cheat list is configuration, not state; a rewind keeps the list that is on now.

### 3.2 Front end

- **Key:** `F8`, held. Free today: `docs/DESIGN.md` §10.5, *"`F2`, `F3`, `F4`, `F8`, `F9` and `H` stay
  free"*. Ignored while the drawer is open (the drawer holds the machine).
- **Config:** NEW `rewind = "off" | "30" | "60" | "120"`, default `"60"`, gb-rust's `RewindSpan` words
  (`src/config.rs:119-157`). Written only when not default.
- **Menu:** `Emulation > Rewind < off | 30 s | 60 s | 120 s >`, live (changing it drops the held history,
  gb-rust `Rewind::set_span`), with the hint `F8` and gb-rust's footer text *"Seconds of play the F8
  rewind key can walk back; off keeps none."* (`src/menu.rs:962-965`).
- **Bar:** while rewinding the speed slot reads `REW` instead of `speed Nx`; `BarState` gains
  `rewind: bool` (gb-rust `status_bar.rs:69-70`, `:201`); the frame counter shows the restored frame.
  With rewind `off`, `F8` shows the notice `rewind is off`.

### 3.3 Where it lives, and the frozen surface

- NEW `src/rewind.rs` (front end, no window type — testable by `cargo test`); `src/main.rs` wiring;
  `src/config.rs`, `src/settings.rs`, `src/menu.rs` for the row; `src/status_bar.rs` for `REW`.
- **Frozen surface:** one additive line in `src/lib.rs`, `pub mod rewind;` (the module list is frozen —
  `src/lib.rs`: *"A lane that needs a new module asks for a §13 amendment rather than editing this
  file"*), made by the maintainer. `src/machine.rs`, `src/system.rs`, `src/addr.rs`, `src/ppu/regs.rs`:
  **no change** — rewind uses the two state methods the trait already has.

## 4. What we do not build

- Not a save-state editor or browser: the ring is not on disk, not listed, not named.
- No rewind of audio (played backwards) — silence while held, as gb-rust.
- No rewind past a reset, a load or a ROM switch.
- No per-frame snapshots (granularity is 6 frames) and no rewind inside the drawer.
- No change to the five save-state slots, `F5`/`F7`, or the `.state` file format.

## 5. Acceptance

1. `cargo test --release` green, including §6; `cargo fmt --check` and `cargo clippy --all-targets -- -D
   warnings` clean.
2. `rewind_then_replay_equals_uninterrupted` passes (needs the full state).
3. The normal frame allocates nothing: `rewind_record_allocates_only_on_snapshot_frames` counts pushes
   over 60 frames (10).
4. **Measured size:** on a synthesized LoROM cartridge with 8 KiB SRAM that writes 256 WRAM bytes and one
   VRAM row per frame, the `60` setting holds ≥ 600 snapshots inside `BYTE_BUDGET`; the implementer reports
   the measured bytes per snapshot (whole and as a patch) and the process memory at a full ring, as
   an earlier investigation in gb-rust did.
5. **Population: no row changes.** The headless `--frames` path never builds a `Rewind`; the full sweep is
   not re-run for this issue, and `rewind_is_absent_from_headless` proves the path.
6. Live check: play 20 s, hold `F8` — the picture walks back, the bar shows `REW`, the sound is silent;
   release — the game plays on from there. Hold `F8` with rewind `off` — notice `rewind is off`.

## 6. Tests to write

`src/rewind.rs` unit tests ported from gb-rust (ring push/pop, eviction by count and by bytes, newest
always kept, patch round trip exact to the byte). `tests/rewind.rs`:
`rewind_then_replay_equals_uninterrupted`, `rewind_restores_the_stored_picture`,
`rewind_record_allocates_only_on_snapshot_frames`, `rewind_clear_on_load_reset_and_open`,
`rewind_is_absent_from_headless`, `rewind_off_takes_no_snapshot`. `tests/config.rs`:
`rewind_key_round_trips`, `default_config_has_no_rewind_line`. `src/status_bar.rs`:
`a_rewind_puts_rew_in_the_speed_slot`.

## 7. Risks and open questions for the owner

- **Blocking prerequisite: the v1 save state.** §2's measurement means `F5`/`F7` in v1 restore only the
  frame counters, and `SPEC.md` §5 item 5 (*"a state saved, reloaded in a fresh process, produces the same
  next-frame checksum"*) passes only on a `NOP` cartridge. `Machine::encode_state`/`decode_state` live in
  the frozen `src/machine.rs`; composing the device sections there is a v1 bug fix the maintainer owns.
  This spec does not do it; it depends on it.
- **Q1. Default on?** gb-rust defaults to 60 s. Default here: `"60"`; cost is ten ~235 KiB encodes a
  second plus up to 128 MiB.
- **Q2. Budget.** 128 MiB like gb-rust; a measured shortfall below 60 s is reported, not hidden (gb-rust
  `rewind.rs` doc records its own SGB shortfall the same way).
- **Q3. Picture in the entry.** Default: store it (§3.1). Alternative: add `Ppu::frame` to the state —
  larger slots and a `STATE_VERSION` bump, rejected by `docs/DESIGN.md` §9.1 for v1.

Size: M
Depends on: the v1 save-state defect (full `Machine::encode_state`/`decode_state`; not one of the sixteen)
