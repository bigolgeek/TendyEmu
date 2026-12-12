# 02. Virtual Boy

**Status:** spec, v1 · **Depends on:** `00-foundation.md` · **Size:** S (~6k EST, S1–S10)
**Route:** port a permissive Rust core (VirtualFriend, MIT) and keep its notices; no firmware; stereo shown
as anaglyph by default.

A 32-bit console with no tile-and-sprite heritage: a V810 CPU, a video chip that composes four frame
buffers through "worlds", two red LED panels fed the same picture with a different eye offset, and a
six-channel wavetable sound unit. It is the cheapest system in M24: no BIOS, no media, one pad, 2D only.

## 1. Verdict and size

1. **Build it.** Cheapest of the nine, and it needs no user-supplied firmware and no media.
2. **Port, don't clean-room.** Two permissively licensed Rust cores exist; the clean-room route would cost
   more than the whole system for no legal gain.
3. **The only display decision is stereo.** Default anaglyph, with side-by-side and single-eye options;
   `Frame` stays one buffer.
4. **v1 proves the machine, not every title.** The official library's tutorials and demos are the
   acceptance path; commercial compatibility is a manual user test.
5. **Cost S, ten slices at one to two weeks each, no licence risk.**

**Survey size, re-checked.** The survey's ~6k is 0.6 × Red Viper's 10,013 core lines. Recounted from the
checked-out trees: Red Viper 10,013 (measured, `wc -l` over `source/{common,gpu,nogpu,opengl}`), rustual-boy
4,599 (core crate only), VirtualFriend 6,502 (35 Rust files under `virtualfriend/`). 0.6 × 10,013 = 6,008;
the port target is a 6,502-line core with savestates already present, so the estimate holds at the top of S.
Red Viper was counted, not read for behaviour: it has no licence.

| evidence | measure |
|---|---|
| Red Viper core (3DS, C) | 10,013 lines; **no licence** — measurement only |
| rustual-boy core (Rust) | 4,599 lines; MIT OR Apache-2.0 |
| VirtualFriend core (Rust) | 6,502 lines; MIT; V810 + VIP + VSU + savestates |
| survey estimate | ~6k (EST, 0.6 × 10,013) |

## 2. What the machine is

| part | what it is | v1 need |
|---|---|---|
| V810 | NEC V810 (uPD70732), 32-bit RISC at 20 MHz, 32 registers, 1 KiB instruction cache (128 entries × 8 B) | interpreter; the cache is modelled as a 1 KiB array with block fill |
| WRAM | 64 KiB pseudostatic RAM at `0x05000000`, 8-bit and 16-bit access, 200 µs settle plus eight dummy reads after power-on | full size and the documented start-up requirement |
| VIP | video processor: two eyes × two frame buffers, 384×224 at 2 bits per pixel (4 red shades); 1,024 objects; 32 worlds; four character tables; background maps, world attributes, column tables | software renderer, both eyes |
| VSU | six channels: five 32-sample, 6-bit wavetable channels and one noise channel; 10-bit stereo at 41,700 Hz; per-channel stereo level, envelope, sweep/modulation on channel 5 | all six, mixed to 48 kHz |
| timer | V810 on-chip timer, used for frame pacing and game logic | one down-counter with interrupt |
| Game Pak | ROM window 16 MiB, mirrored by image size; optional battery-backed RAM, 0–8 KiB on commercial paks | ROM + 8 KiB cart RAM |
| pad | Double-Grip controller: left and right D-pads, A, B, L, R, Start, Select; read serially at 31.25 kHz per button | both D-pads, all six buttons |
| display | two 384×224 red LED panels, 4 shades, 50 Hz (20 ms frame) | one RGBA frame per eye, composed in the core |

Sources: *Sacred Tech Scroll* (Planet Virtual Boy): CPU, VIP, VSU and Game Pak chapters, and the console
specification page it links (20 MHz, 1 KiB cache, 1 MiB DRAM + 512 KiB P-SRAM, 512–2048 KiB ROM, 0–8 KiB
battery RAM).

**Reuse.** No existing crate covers a 32-bit RISC, a wavetable synthesiser or a segment-free bitmap
compositor, so the core is new. Everything around it is reused unchanged: `crates/tendy-core/src/lib.rs`
(`Frame`, `Buttons`, `Capabilities`, `Machine`, the state container, `crc32`, `fnv1a64`) and the app's
pacer, settings and menu. Detection extends `crates/tendy-detect/src/extension.rs` and `signature.rs`; no
new crate for detection.

## 3. Detection

### 3.1 Evidence

A Virtual Boy image has no magic number. Two structural facts identify it:

- **Size.** The Game Pak ROM is mirrored by a size mask, so an image is a power of two, 1 KiB to 16 MiB.
  Commercial paks are 512 KiB, 1 MiB or 2 MiB; homebrew tests can be 1 KiB.
- **Header.** The last `0x220` bytes of the image hold a 32-byte header followed by a 512-byte exception
  vector table. The header sits at the top of the mirrored ROM because the V810's reset slot is
  `0xFFFFFFF0`, which the mirror maps to `len - 0x10`.

| field | offset from end of file | size | test |
|---|---|---|---|
| title | `-0x220` | 20 | Shift-JIS; at least one printable non-space byte |
| reserved | `-0x20C` | 5 | should be zero; not required (replicas) |
| maker code | `-0x207` | 2 | ASCII alphanumeric |
| game code | `-0x205` | 4 | ASCII alphanumeric |
| version | `-0x201` | 1 | any byte; major is always 1 |
| exception vectors | `-0x200` | 512 | 16-byte instruction slots; reset at `-0x10` |

Extensions: `.vb` (the common one) and `.vboy`. Signature beats extension, and the existing conflict notice
applies with the system names swapped. A `.vb` file that fails the header test still opens by extension,
with one status-line notice; size is the only hard gate.

### 3.2 Refusals

| case | text |
|---|---|
| no signature, no `.vb` or `.vboy` extension | `refused: not a recognised ROM (<file>)` |
| `.vb` but size not a power of two, or outside 1 KiB–16 MiB | `refused: <file> is not a Virtual Boy ROM (size must be a power of two, 1 KiB to 16 MiB)` |
| size valid but header implausible | opens by extension; status line `Virtual Boy (header not recognised)` |
| archive holding more than one candidate | existing `refused: no ROM inside <archive>` / member-size rules, unchanged |

## 4. Boot and firmware

**The user supplies no firmware.** The cartridge is the boot device: at power-on the V810 fetches its reset
slot at `0xFFFFFFF0`, which is the last 16 bytes of the Game Pak image, and those instructions jump into the
game's own init code. There is no IPL, no BIOS and no boot ROM to dump. A copy of the console's service
manual is not needed either.

The consequences for the spec:

1. **A dump under `0x220` bytes cannot boot** — it has no vector table. Refused by size.
2. **WRAM start-up is real.** The core must wait 200 µs and do eight dummy reads after reset, or the first
   game write can be lost. This is one line in the bus, and S3's test pins it.
3. **No region.** The display and the pad are the same worldwide; the language lives in the game.

Sources: *Sacred Tech Scroll*, CPU power-on and Game Pak chapters.

## 5. v1 scope

**In:** V810 interpreter with the integer subset the library uses (no FPU on the console); 1 KiB
instruction cache; 64 KiB WRAM; VIP: 32 worlds, four character tables, background maps, affine and normal
objects, column table, 4 shades, both eyes; VSU: six channels with envelope, sweep and noise, 41.7 kHz
stereo; timer and interrupts; both D-pads and six buttons; 8 KiB battery RAM; states; detection and
refusals; stereo presentation.

| excluded | why |
|---|---|
| link cable | the port is real but no v1 software path; needs two instances and a protocol, its own slice |
| shutter-glasses / LCD ghosting timing | the panel's persistence is cosmetic; anaglyph and SBS are the product |
| flash carts, cheat devices | not part of the console |
| ROMs over 16 MiB | outside the address window; cannot boot |
| 2-player | follows the link cable |
| overclock, texture packs, TAS, debugger | features, each its own spec; the debugger is a later slice of its own |

**Stereo presentation.** The core keeps two native buffers (left, right) and composes the boundary frame:

| setting | `frame()` | pixels |
|---|---|---|
| anaglyph (default) | red channel = left eye, green+blue = right eye | 384×224 |
| side-by-side | left eye then right eye | 768×224 |
| left eye / right eye | one eye, full colour | 384×224 |

`frame_checksum()` hashes the two native buffers, never the composed RGBA, so the pin is independent of the
presentation choice. A new `Capability::Stereo3d` puts one row in the menu; the row calls the new provided
method `set_stereo_mode(Stereo)`.

## 6. Contract needs

| change | detail |
|---|---|
| `SystemKind` | new variant `VirtualBoy`; tag `"VB  "`; `key()` = `vb`; `display_name()` = `Virtual Boy`; `legacy_state_magic()` = `None` |
| `Buttons` | four new bits: `R_UP` `R_DOWN` `R_LEFT` `R_RIGHT` at bits 17–20, for the right D-pad; `ALL` grows from 17 to 21 entries; no other system reads them |
| `Capability` | `Stereo3d = 27`; menu row for the display setting |
| `tendy-detect` | `Format::Vb`; `.vb` and `.vboy` in the extension table; header probe in the signature module |
| battery | `battery_extension()` = `srm`; 8,192-byte body |
| states | tag `"VB  "`, container v2, CRC-32 over the blob |
| `Machine` methods | one new provided method, `set_stereo_mode(Stereo)`, so the menu's presentation row reaches the core; `set_buttons` carries both D-pads, `set_channel_mask` mutes VSU channels, `frame()` carries the composed picture |

No second screen, no touch, no disk, no recompiler in v1. The app's window stays 2D.

## 7. Save-state composition

| section | bytes |
|---|---|
| V810 registers, PSW, ECR, PC | 256 |
| instruction cache (128 × 8 B + tags) | 1,088 |
| WRAM | 65,536 |
| VIP memory (frame buffers, character tables, maps, world/column/object tables, registers) | 262,144 |
| VSU waveform RAM (5 × 128 B) + modulation RAM + registers | 1,664 |
| timer and interrupt state | 64 |
| Game Pak RAM (worst case) | 8,192 |
| pad latch and header copy | 64 |
| **total** | **339,008** |

Tag `"VB  "`, container v2, CRC-32. Rewind on: a 339 KB state is cheap next to the N64's 4 MB and the
ring can hold the same depth.

## 8. Acceptance tests

### 8.1 Public ROMs

| item | licence | use |
|---|---|---|
| `agg23/virtualboy-test-roms` | MIT | V810, timer and video exercises; source-only, built with a V810 assembler |
| VUEngine Platformer Demo | MIT | real game loop, both eyes, VSU; source-only, needs the VUEngine toolchain |
| VUEngine SPONG | MIT | two-player demo; manual only in v1 |

None is committed. The first two build in CI as an optional job; until that job exists they are manual
checks, not slice criteria.

### 8.2 Synthetic images built in code

The test writes a power-of-two image with a header at the end and a reset slot that loops on a V810 `br`;
no Nintendo bytes. Named tests:

| test | proves |
|---|---|
| `detects_a_256k_header` | size + header + extension order |
| `refuses_a_non_power_of_two_size` | the hard gate and its wording |
| `reset_slot_enters_the_cartridge` | boot from `0xFFFFFFF0` without firmware |
| `wram_power_on_sequence` | 200 µs wait and eight dummy reads |
| `vip_draws_a_384x224_frame` | world 0, background map, one object, 4 shades |
| `vip_affine_and_column_table` | affine object and per-column brightness |
| `vsu_drains_41700hz_stereo` | six channels, stereo pan, noise |
| `pad_reads_both_d_pads` | left and right pads are independent |
| `cart_ram_round_trips_8k` | battery body through the app path |
| `stereo_modes_compose_one_frame` | anaglyph, side-by-side and single eye |
| `state_round_trips_339k` | v2 container, tag, CRC, exact size |
| `vb_opens_from_the_menu` | detection → core → first frame |

### 8.3 Frame pins

FNV-1a 64 over the two native buffers after 600 frames, one pin per synthetic demo, in
`crates/tendy-vb/tests/pins.txt`. Values are recorded at S4; a reviewer checks two runs agree. A change is a
picture change with its own issue. Commercial-ROM pins stay a user's manual test and are never committed.

The public test ROMs can add pins once their toolchains are reproducible in CI; that is a later slice, not a
v1 gate.

## 9. Performance

| target | figure | method |
|---|---|---|
| CPU | 2 × real time = 40 M V810 cycles/s | `cargo test --release -p tendy-vb --test perf -- --nocapture`, 10 s loop on the reference host (AMD Ryzen 7 5800X3D, 32 GiB, Windows 11) |
| whole frame | 600 frames (12 s of console time) in **≤ 6 s** wall clock | same binary, one frame per 400,000 cycles at 50 Hz |
| VIP | a 384×224×2-eye frame in **≤ 4 ms** | S4 benchmark, 600 frames |
| VSU | 41,700 stereo samples/s with all six channels | S7 test drains one second and checks the rate |

Miss the CPU target: the interpreter's dispatch is the cause (per-instruction allocation, no cache fast
path). Fix that before re-baselining. The VIP budget is half of a 20 ms frame, chosen here, not measured.

## 10. Slices

| id | delivers | named test | depends on | weeks |
|---|---|---|---|---|
| S1 | detection, header probe, refusals, `Format::Vb` | `detects_a_256k_header` | — | 1 |
| S2 | V810 interpreter, cache, exceptions | `reset_slot_enters_the_cartridge` | S1 | 2 |
| S3 | bus, WRAM start-up, timer, interrupts | `wram_power_on_sequence` | S2 | 1–2 |
| S4 | VIP frame buffers, worlds, background maps, shades, pins | `vip_draws_a_384x224_frame` | S3 | 2 |
| S5 | affine objects, normal objects, column table, brightness | `vip_affine_and_column_table` | S4 | 1–2 |
| S6 | stereo presentation (anaglyph, SBS, single eye) | `stereo_modes_compose_one_frame` | S4 | 1 |
| S7 | VSU six channels, envelope, sweep, noise, resampling | `vsu_drains_41700hz_stereo` | S3 | 1–2 |
| S8 | pad, cart RAM, battery, menu/status | `pad_reads_both_d_pads` | S2 | 1 |
| S9 | states, container v2, rewind probe | `state_round_trips_339k` | S6, S8 | 1 |
| S10 | app integration, status line, open-from-menu | `vb_opens_from_the_menu` | S9 | 1 |

S2 and S4 move the estimate: a slow interpreter grows S2, a missed object mode grows S5.

## 11. Licence census and route

| project | measure | licence (verified) | how verified | borrowable |
|---|---|---|---|---|
| VirtualFriend | 6,502 Rust lines, 35 files, playable, savestates | MIT | `LICENSE` text, © 2024 Adam Gastineau; GitHub metadata MIT | **yes**, notice per file |
| rustual-boy | 4,599 Rust lines, core crate | MIT OR Apache-2.0 | `LICENSE-MIT` + `LICENSE-APACHE`; GitHub licence API | **yes**, `NOTICE` per file |
| Red Viper | 10,013 C lines | none (all rights reserved) | GitHub license API returns `null`; Reality Boy non-commercial heritage | **no** — counted, not read |
| *Sacred Tech Scroll* | hardware document | author's document, facts cited | page text | facts paraphrased, sentences not copied |

**Recommended route:** port the VirtualFriend core as a unit into a new `crates/tendy-vb` — the V810, VIP,
VSU, bus, cartridge and savestate modules — keeping the MIT text in `THIRD-PARTY-NOTICES.md` and the
per-file copyright line. Adapt only the boundary: native frame pair instead of its Apple-facing targets, and
`Machine` instead of its system wrapper. rustual-boy stays a second permissive reference for the same
modules; if its VSU is clearer, port that file and keep its Apache notice, which the GPL-3 app may combine.

This is a **port**, not a clean-room build: the spec says so, the notices say so, and the provenance gate
gets one path-keyed entry per ported file. Adding the two project names to the gate's emulator list is LEG
E's change. No shipped firmware, BIOS or game image exists on this route.

## Open questions

- **Anaglyph default or side-by-side?** Recommended: anaglyph; a 2D window shows depth with no extra UI.
- **Is 1 KiB a safe minimum?** Recommended: yes for synthetic tests; commercial dumps are 512 KiB and up.
- **Cache in the state?** Recommended: yes; it is CPU state and costs 1 KiB.
- **8 KiB cart RAM default for every title?** Recommended: yes, with a per-game `none` override by game code;
  absent RAM reads as open bus and harms nothing.
- **Link cable in v1?** Recommended: no; its own slice after the pad is stable.
