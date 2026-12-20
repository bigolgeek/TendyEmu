# 01. Foundation — what any next-generation core needs

**Status:** spec, v1 · **Depends on:** nothing · **Size:** M · **Blocks:** every N64 and GC slice.

The contract work that lands once, so `02` and `03` can describe hardware instead of plumbing.
Every statement about today's shape was read from the worktree on `spec/n64-gc`.

## 1. System identity

| variant | 4-byte state tag | settings key | display name | legacy state magic |
|---|---|---|---|---|
| `Gb` | `"GB  "` | `gb` | Game Boy | `"GBST"` |
| `Gba` | `"GBA "` | `gba` | Game Boy Advance | `"GBAG"` |
| `Nes` | `"NES "` | `nes` | NES | `"NESS"` |
| `Snes` | `"SNES"` | `snes` | Super NES | `"SNST"` |
| `N64` | `"N64 "` | `n64` | Nintendo 64 | none |
| `Gc` | `"GC  "` | `gc` | GameCube | none |

- `ALL` becomes `[SystemKind; 6]` in menu order: `Gb, Gba, Nes, Snes, N64, Gc`.
- `tag()`, `key()` and `display_name()` gain one arm each; a contract test walks `ALL` and keeps
  the tags unique.
- **`legacy_state_magic` changes shape** from `[u8; 4]` to `Option<[u8; 4]>`: the four existing
  variants return `Some`, the two new ones `None`, and `state::unwrap` skips its legacy loops for
  `None`. Four zero bytes would make any state beginning with zeros look like a legacy state.

### 1.2 Every exhaustive match that must grow

| file | site | change |
|---|---|---|
| `crates/tendy-core/src/lib.rs` | `SystemKind`, `ALL`, `tag`, `key`, `display_name`, `legacy_state_magic` | two variants; `ALL` grows; legacy returns `Option` |
| `crates/tendy-core/src/lib.rs` | `Capability` | five variants (§1.3) |
| `crates/tendy-core/src/state.rs` | `VERSION`, `HEADER_LEN`, `wrap`, `unwrap` | container v2 (§4) |
| `crates/tendy-core/tests/contract.rs` | tag/key/name tests | two rows each |
| `crates/tendy-core/tests/state_container.rs` | round trips | v1 and v2 acceptance |
| `crates/tendy-detect/src/lib.rs` | `Format` | `N64Cart`, `GameCubeDisc` |
| `crates/tendy-detect/src/signature.rs` | `identify` | two probes, before SNES scoring |
| `crates/tendy-detect/src/extension.rs` | `format_of` | `.z64 .v64 .n64 .rom`, `.iso .gcm` |
| `app/tendyemu/src/loader.rs` | `build` at line 120 | N64/GC arms; GC IPL check |
| `app/tendyemu/src/menu.rs` | `Systems` mask at line 185 | one bit per kind |
| `app/tendyemu/src/audio.rs` | sample rate at line 653 | 44.1 kHz class (N64), 48 kHz (GC) |
| `app/tendyemu/src/first_run.rs` | saves at 338, folders at 417 | N64 `.eep`/`.srm`/`.fla`, GC `.gci` |
| `app/tendyemu/src/states.rs` | slots at 35, names at 84 | N64/GC slots |
| `app/tendyemu/src/display.rs` | picture sizes at 83 | N64 up to 640×480; GC 640×480 |
| `app/tendyemu/src/gamepad.rs` | `poll` | four pads, stick, triggers, rumble |
| `app/tendyemu/src/rewind.rs` | depth probe | measure one state at load |

Every row was read at this commit; three were re-pinned. Line numbers elsewhere drift by ±4 as the
files move.

`paths.rs` and `headless.rs` loop over `ALL`, so they gain folders and status words automatically.

### 1.3 Capabilities

| capability | value | shown when |
|---|---|---|
| `AnalogStick` | 20 | the system has an analog stick |
| `FourPlayers` | 21 | four ports are emulated |
| `Rumble` | 22 | the core can drive a motor |
| `ControllerPak` | 23 | N64 pak storage is present |
| `MemoryCard` | 24 | a GC card is present |

Values 0–19 keep their numbers; a test pins the count.

## 2. The `Machine` gap table

All 29 methods: 23 required, 6 provided. "Reusable" means unchanged; "widened" means a type change;
"new" means an added method.

| # | method | today | N64 / GC need | verdict |
|---|---|---|---|---|
| 1 | `kind` | `SystemKind`, 4 variants | 2 more | **widened enum** |
| 2 | `console_name` | `&'static str` | "Nintendo 64 (NTSC)", "GameCube" | reusable |
| 3 | `cart_identity` | title + CRC-32 | N64 title at `$0020`; GC disc ID at `$0000`–`$0005` until the banner is read; CRC-32 of the file | reusable |
| 4 | `cart_storage` | `String` | "Cartridge + 4 Kbit EEPROM", "Disc + card A" | reusable |
| 5 | `capabilities` | bitset | analog, 4 players, rumble, pak, card | **widened enum** |
| 6 | `run_frame` | returns `u32` cycles | N64 1,562,500; GC 8,100,000 at 60 Hz | reusable |
| 7 | `frames` | `u64` | no change | reusable |
| 8 | `frame_rate` | `f64` | 60 NTSC, 50 PAL | reusable |
| 9 | `reset` | no args | no change | reusable |
| 10 | `frame` | RGBA `Frame<'_>` | up to 640×480 = 1,228,800 bytes | reusable for software; a GPU path needs a present method (§6) |
| 11 | `frame_checksum` | FNV-1a 64 over the buffer | larger buffer | reusable |
| 12 | `set_sample_rate` | `u32` Hz | app output stays 48,000 Hz | reusable |
| 13 | `sample_rate` | `u32` Hz | same | reusable |
| 14 | `drain_audio` | stereo `f32` | 16-bit stereo sources, converted | reusable |
| 15 | `channel_names` | `&'static [&'static str]` | HLE mixers have no stable set at first | reusable; `&[]` |
| 16 | `set_channel_mask` | `u8` | no named channels yet | reusable; no-op |
| 17 | `set_buttons` | `Buttons(u16)`, 12 bits | N64 15 buttons + stick; GC 10 + 2 analog triggers | **widened type + new methods** |
| 18 | `battery_body` | `Option<Vec<u8>>` | N64 cart save fits; GC cards do not | reusable for N64; cards use new methods |
| 19 | `load_battery_body` | bytes + `now_ms` | same | reusable |
| 20 | `save_state` | `Vec<u8>` | 4.34/8.53 MB (N64), ~45 MB (GC) | reusable; size guard (§4.3) |
| 21 | `load_state` | blob + `StateRefusal` | no change | reusable |
| 22 | `as_any` | `&dyn Any` | no change | reusable |
| 23 | `as_any_mut` | `&mut dyn Any` | no change | reusable |
| 24 | `state_refusal` | provided; GB only | also refuse an oversized blob | **reused, extended** |
| 25 | `tick_rtc` | provided no-op | only Animal Forest's cart RTC, later | usable as-is |
| 26 | `set_sgb_border` | provided no-op | unused | usable as-is |
| 27 | `set_tilt` | provided no-op | unused | usable as-is |
| 28 | `disk_side` | provided `None` | GC is one disc | usable as-is |
| 29 | `next_disk_side` | provided `None` | same | usable as-is |

### 2.1 New provided methods

| method | default | purpose |
|---|---|---|
| `set_stick(player: u8, stick: Stick)` | ignores | analog stick per player |
| `set_buttons_for(player: u8, buttons: Buttons)` | player 0 forwards to `set_buttons` | digital pad per player |
| `set_rumble(player: u8, on: bool)` | ignores | rumble per player |
| `set_triggers(player: u8, left: u8, right: u8)` | ignores | GC analog L/R |
| `controller_pak(player: u8) -> Option<Vec<u8>>` | `None` | persist a 32,768-byte N64 pak |
| `load_controller_pak(player: u8, bytes: &[u8]) -> Result<bool, String>` | `Ok(false)` | load one back |
| `memory_card(slot: u8) -> Option<Vec<u8>>` | `None` | persist a GC card |
| `load_memory_card(slot: u8, bytes: &[u8]) -> Result<bool, String>` | `Ok(false)` | load one back |

The app owns the files and passes bytes in, as it already does for a battery body.

## 3. Input

```text
Stick { x: i16, y: i16 }   // -32768 ..= 32767, +x right, +y up
```

- The app applies the existing per-axis deadzone (`gamepad.rs`, `DEADZONE = 0.35`) once. Cores do
  not apply a second one.
- A digital pad press synthesises full deflection, no ramp; there is no second device to blend with.
- Each core scales to `-128..=127` per axis, rounding half away from zero, clamping. The N64's
  octagonal gate is not modelled in v1; no test ROM can prove it without a physical stick.
- `player` is `0..=3`; the app polls XInput slots 0–3 and the keyboard is player 0.

`Buttons` widens from `u16` to `u32`; bits 0–11 keep their meanings and numbers. New bits:

| bit | name | system |
|---|---|---|
| 12 | `C_UP` | N64 |
| 13 | `C_DOWN` | N64 |
| 14 | `C_LEFT` | N64 |
| 15 | `C_RIGHT` | N64 |
| 16 | `Z` | N64, GC |

`Buttons::ALL` grows from 12 to 17 rows for the keys file; a missing row falls back to its default.
The four existing cores name constants, not raw bits, so they keep compiling; the mechanical edits
are the field type, `GamepadState::buttons`, and any `Buttons(0)` literal.

Triggers are not bits and not stick axes: `set_triggers(player, left: u8, right: u8)` carries the
GC's analog L/R, default ignoring them.

| media | owner | size | contract |
|---|---|---|---|
| N64 cart save | core | 512 B, 2 KiB, 32 KiB, 128 KiB | `battery_body` (existing) |
| N64 Controller Pak | app file per player | 32,768 B (128 × 256-byte pages, 5 reserved) | `controller_pak` |
| N64 Rumble Pak | core | — | `set_rumble` |
| GC memory card | app file per slot | 512 KiB, 2 MiB, 8 MiB | `memory_card` |
| GC rumble | core | — | `set_rumble` |

The app flushes a pak or card on close, on the same path that already writes a battery body. A
missing file is a blank medium, not a refusal.

## 4. Save states

### 4.1 Container v2

| offset | size | field |
|---|---|---|
| 0 | 4 | `TNDY` |
| 4 | 2 | version = 2 |
| 6 | 4 | system tag |
| 10 | 4 | blob length, little-endian |
| 14 | 4 | CRC-32 (IEEE) of the blob |
| 18 | blob length | core blob |

Why bump: a 45 MB GC state is a different failure class from a 250 KiB SNES state, and four bytes
catch a torn write. Version 1 (14-byte header, no CRC) still loads; the reader accepts
`version <= 2` and checks the CRC only for v2. No core's blob layout moves.

### 4.2 Blob sizes

| system | composition | worst case |
|---|---|---|
| N64, 4 MiB | RDRAM 4,194,304 + SP IMEM/DMEM 8,192 + RDP registers/TMEM 4,608 + MI/PI/RI/SI/AI/VI 256 + PIF RAM 64 + CPU 1,024 + cart save 131,072 | **4,339,520 B** |
| N64, 8 MiB | the same plus 4,194,304 | **8,533,824 B** |
| GC | main RAM 25,165,824 + ARAM 16,777,216 + EFB 2,097,152 + texture cache 1,048,576 + DSP 24,576 + registers ~4,096 | **~45.1 MB** (estimate, measured in G5) |

The GC figure is a sum of the hardware sizes, not a measurement. N64 figures are exact for the
composition given; chip sizes are cited in `02` §1.

### 4.3 Size guard

Before allocating, the app checks `blob_len` against a **64 MiB** per-state cap and refuses with
`refused: the save state is <n> MB, over the 64 MB limit`, leaving the game running. Nothing over
64 MiB is a valid state for either system.

### 4.4 Rewind policy

The ring is `BYTE_BUDGET = 128 MiB`, a snapshot every 6 frames (ten a second), plus the picture.
The ring is shared by every core (`app/tendyemu/src/rewind.rs`) and is in memory only.

A snapshot older than the newest is stored as a run delta from the one after it when that is
smaller, otherwise whole:

- **Header**: `u32` snapshot length, then `u32` CRC-32 (IEEE) of the body.
- **Body**: runs of skipped unchanged bytes and literal older bytes; trailing unchanged bytes are
  implied. A run with skip `0..=14` and literal length `1..=14` takes one header byte (high nibble
  skip, low nibble literal length). Longer runs take `0xFF` followed by two unsigned LEB128 varints
  (skip, literal length), then the literal bytes.
- **Whole-snapshot fallback**: a delta is used only when both snapshots have the same length (that
  length fits `u32`) and the delta is strictly smaller than the whole snapshot; otherwise the older
  snapshot is stored whole.
- **Pop**: the newest snapshot is always held whole; `pop()` hands out the newest and rebuilds the
  one before it from the popped entry against it. A corrupt header, CRC or run bounds, or a length
  mismatch, clears the ring rather than returning a snapshot.
- **Keyframes**: a full keyframe is written every 64 snapshots (`KEYFRAMES_EVERY`) so no delta
  chain is longer than 64.

| system | whole state + 640×480 picture | snapshots in 128 MiB (whole) | seconds (whole) |
|---|---|---|---|
| GB / GBA / NES / SNES | kilobytes | hundreds | 10 (capped by the setting) |
| N64, 4 MiB | 4.34 + 0.31 MB | ~28 | 2.8 |
| N64, 8 MiB | 8.53 + 0.31 MB | ~14 | 1.4 |
| GC | 45.1 + 1.23 MB | ~2 | 0.2 |

The whole-state column is a floor. Measured on the DS probe (`crates/tendy-nds/tests/perf.rs`,
`rewind_probe`; whole state 5,453,341 B), the raw run delta is 138 B for a flat-image 2D scene
(base page delta 2,640 B) and 87,951 B for the 2,000-polygon 3D scene (base page delta 332,640 B).
Keyframes dominate a steady-state average: every 64 pushes stores a whole snapshot, so the average
cost per snapshot is `(63*delta + whole)/64`. That gives 87,807 B (~1,528 snapshots, ~152.8 s at
128 MiB) -> 85,344 B (~1,572 snapshots, ~157.2 s) for 2D, and 412,651 B (~325 snapshots, ~32.5 s)
-> 171,785 B (~781 snapshots, ~78.1 s) for 3D with the probe's 87,951 B delta (or 152,239 B, ~881
snapshots, ~88.1 s, with the 68,095 B average measured over 128 snapshots spaced 6 frames apart).
So the 2D delta win is keyframe-bound (~1.03x steady-state) and 3D history becomes ~1.3-1.5
minutes at 128 MiB. These DS figures are state-only: the ring snapshot also carries the 256×384
DS picture, so they overstate real DS history; no picture-inclusive duration has been measured yet.

An earlier measurement under the page encoding put an N64 full-screen redraw at 0.46 MiB per
snapshot, keeping 24.1 s of history at 4 MiB RDRAM and 21.3 s at 8 MiB (18.0 s for full redraw plus
256 KiB of churn a frame); those N64 figures were not re-measured with the run encoding.

**Policy:** every implemented system offers rewind with a 10-second default, clamped by
`BYTE_BUDGET`. N64's recorded delta history (page encoding) clears the three-second floor; the
classic systems store kilobytes per snapshot and have always cleared it. GC never offers rewind
while its state buys under a second of history at the budget.

## 5. Performance

Every core today is an interpreter; there is no JIT, `dynasm` or Cranelift. That suits a 4 MHz Game
Boy and does not suit a 486 MHz PowerPC, and 93.75 MHz MIPS is at the edge of what a Rust
interpreter can do. Treat a recompiler as likely for both; let the spikes decide.

| spike | requirement | pass mark | command |
|---|---|---|---|
| MIPS | 1.2 × 93.75 MHz = **112.5 M instr/s** | ≥ 112.5 M/s for 10 s, one thread | `cargo run --release -p tendy-spike-mips -- --seconds 10` |
| PowerPC | 1.2 × 486 MHz = **583.2 M instr/s** | ≥ 583.2 M/s for 10 s, one thread | `cargo run --release -p tendy-spike-ppc -- --seconds 10` |

Reference machine: AMD Ryzen 7 5800X3D, 32 GiB, Windows 11, release build. The N64 figure assumes
one instruction per cycle, which flatters the CPU; it is a floor. If MIPS misses, a block
recompiler joins S2 before S3. Spike code lives outside the workspace, prints one number, and is
deleted when its slice lands.

## 6. Rendering

The current path — core converts to RGBA8888, returns `Frame<'_>`, macroquad uploads a texture — is
the minimum viable path for 3D too:

1. the core owns an RGBA buffer at native size (N64 320×240 typical, up to 640×480; GC 640×480);
2. the software RDP or TEV renderer writes into it;
3. `frame()` returns it unchanged.

The cost is CPU fill: 307,200 bytes at 320×240, 1,228,800 at 640×480. That is a rasterizer budget,
measured in S6 and G3, not a handoff problem.

A GPU backend is a different contract: parallel-rdp owns a Vulkan device, swapchain and present, so
macroquad must hand over the window or accept a readback. That is one M slice for surface and
present, one L for the RDP bridge and synchronisation. An OpenGL RDP would be written from
documentation; no permissive implementation exists. Ship software first, keep the command boundary
narrow, and treat parallel-rdp as the speed lane behind it.

## 7. Detection

New rows run **after** the existing magic-number rows (NES, GB, GBA) and **before** the SNES scoring
row, so an N64 cartridge never reaches a heuristic.

| check | offset | value | result |
|---|---|---|---|
| N64 big-endian | `$0000` | `80 37 12 40` | N64, native order |
| N64 byteswapped | `$0000` | `37 80 40 12` | N64, swap 16-bit pairs |
| N64 little-endian | `$0000` | `40 12 37 80` | N64, reverse each word |
| GC disc | `$001C` | `C2 33 9F 3D` | GameCube disc |
| Wii disc | `$0018` | `5D 1C 9E A3` | **refused**, named as Wii |

The N64 matcher compares the first three bytes. Byte `$00` is a reserved constant and is not part
of the PI BSD DOM1 configuration; bytes `$01`–`$03` carry it, and the fourth byte is LAT, the
latency setting that varies between dumps, so it goes in the status line, not the decision. Full
rules in `02` §2 and `03` §3.

| case | refusal |
|---|---|
| nothing matched | `refused: not a recognised ROM (<file>)` (unchanged) |
| Wii disc | `refused: <file> is a Wii disc; TendyEmu does not play Wii` |
| GC without IPL | `refused: GameCube needs an IPL file that Nintendo owns; add your own in Settings ▸ GameCube` |
| compressed disc, when GC is scheduled | `refused: <file> is a compressed disc image; only .iso and .gcm are read` |
| oversized file, when GC is scheduled | `refused: <file> is <n> GB, over the 1.5 GB single-file limit` |
| oversized state | `refused: the save state is <n> MB, over the 64 MB limit` |

## 8. Failure modes

| situation | user sees | app does |
|---|---|---|
| GC disc, no IPL | refusal with the Settings path | keeps the library open; no core built |
| RVZ/WIA/CISO, when GC is scheduled | compressed-disc refusal | no extraction attempt |
| Wii disc | Wii refusal | no core built |
| state over 64 MiB | state refusal | nothing allocated; game still running |
| rewind depth under 3 s | row hidden, one Settings line | no ring allocated |
| 45 MB state cannot allocate | `refused: not enough memory for a GameCube state` | fallible reserve before the load |

Rust aborts on a failed allocation by default, so the state path checks the size first and uses a
fallible reserve for the one allocation whose size the container states.

## 9. SPEC amendment (approved 2026-11-30)

> **SPEC AMENDMENT (approved 2026-11-30, D1 = A)** — this changes `SPEC.md` only as follows.
>
> **§1.** Before: *"One desktop application that plays Game Boy, Game Boy Color, Super Game Boy,
> Game Boy Advance, NES and Super NES games."* After: *"… NES, Super NES and Nintendo 64 games."*
>
> **§3.** Add:
>
> | system | file types | notes |
> |---|---|---|
> | Nintendo 64 | `.z64` `.v64` `.n64` `.rom` | byte order normalised on load; 4 or 8 MiB RDRAM |
>
> **§4.** Add the N64 rows from §7, after the magic-number rows and before SNES scoring.
>
> **§6.** Unchanged: `MIT OR Apache-2.0`, because both borrowed parts are permissive (ares ISC,
> parallel-rdp MIT). The GPL-3.0 variant (D1 = B) was declined on 2026-11-30.
>
> **Principles.** 1 is unchanged (one binary). 3 does not apply: there is no earlier core to
> import, so the new slices are builds. 4 is unchanged: no ROM or BIOS enters the repo. 6 is
> unchanged (see above).

## Open questions

- **Keep `Buttons` a public field, so widening it is source-breaking?** Recommended: yes; there are
  no external users.
- **Is a 64 MiB state cap enough?** Recommended: yes; it is more than the largest state either
  system can produce — ≈1.5× the 45.1 MB GC estimate, ≈7.9× the 8.53 MB N64 blob.
- **Probe rewind at load or first use?** Recommended: at load, so the menu is right on first open.
- **Does N64 v1 need a PIF ROM?** Recommended: no; IPL3 runs from the cartridge and CIC timing is
  injected. Revisit only if a title depends on the PIF's own code.
