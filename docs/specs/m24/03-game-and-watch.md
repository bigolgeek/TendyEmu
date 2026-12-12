# 03. Game & Watch

**Status:** spec, v1 · **Depends on:** `00-foundation.md` · **Size:** S for the core and the six
SM5A/SM510 devices (~7.6k EST), plus S6's ten SM511 models (+2-3 weeks); M once the full library is in
scope.
**Route:** port the SM5xx CPU cores (BSD-3-Clause) and write our own device tables; the user supplies the
MCU dump, and nothing else.

A handheld from before framebuffers: a 4-bit Sharp microcontroller, a segment LCD wired directly to its
output latches, a piezo beeper and two buttons. There is no video chip to emulate, no BIOS, no media and no
save RAM. The work is the CPU and the per-device table that says which LCD segment is which picture element.

## 1. Verdict and size

1. **Build it.** The cheapest new system after the Virtual Boy, and the only one with no firmware question
   at all.
2. **Port the CPU, own the tables.** MAME's SM5xx cores are 1,856 lines, BSD-3-Clause, and cover every
   model in the line; the device tables are facts we write ourselves.
3. **Sixteen devices, not fifty-nine.** The 1980–81 SM5A set plus Donkey Kong prove the core and the
   dual-screen path; S6 adds ten SM511 models as table work. The rest of the driver's models can follow
   without new architecture.
4. **The picture is a segment latch, not a framebuffer.** Render it into a fixed canvas; hash the latch for
   pins, not the pixels.
5. **Cost S for the six-device core, ~7.6k; the ten SM511 models add 2-3 weeks of table work.** The full
   library is M/L and mostly data.

**Survey size, re-checked.** The survey's 7.6k is 0.6 × 12,663. Recounted: the Game & Watch driver and its
header together are **12,663 lines** (12,545 + 118), exactly the survey figure. The SM5xx CPU device sources
are a separate **1,856 lines** (eight files, measured). A port of the CPUs is 1.8k of borrowed code; the new
work is the device tables and the segment renderer, estimated at 0.6 × the driver, so ~7.6k. Tier S, at the
top of it.

| evidence | measure |
|---|---|
| MAME Game & Watch driver + header | 12,663 lines (verified by line count) |
| MAME SM5xx CPU device sources | 1,856 lines across eight files |
| survey estimate | ~7.6k (EST, 0.6 × 12,663) |
| devices in the driver | 176 machine entries (the handhelds it covers); v1 implements sixteen |

## 2. What the machine is

| part | what it is | v1 need |
|---|---|---|
| CPU | Sharp SM5A, SM510 or SM511, 4-bit, 32.768 kHz crystal; Harvard ROM/RAM; 4-bit ALU, 8-bit program counter, 2-level stack | interpreter for all three cores; SM512 later |
| ROM | SM5A 1,856 bytes (0x740); SM510 2,048 or 4,096 bytes (Donkey Kong is 4,096); SM511 adds a 256-byte melody ROM | 1,856–4,096 bytes in, no header |
| RAM | a few dozen 4-bit nibbles (32–128 depending on model), plus the display latch | 64 B worst case in the state |
| LCD | segment panel driven straight from the output latches: commons × segments, multiplexed; no framebuffer, no refresh clock | a per-device segment map and a canvas |
| sound | one-bit piezo, toggled by the program; SM511 adds a melody ROM and a simple tone generator | 1-bit beeper; SM511's tone generator and melody controller are in; melody images out of v1 |
| input | Game A, Game B, Time, left/right (some models a multi-position lever); ACL is a reset pin | four logical buttons plus reset |
| power | two LR43/SR43 cells; no battery-backed memory | nothing to save |

Sources: MAME's Game & Watch driver (machine table, ROM sizes and CRCs, BSD-3-Clause) and the public
datasheets for the Sharp SM5xx family. The driver's own header states the LCD graphics ship as external SVG
files, which is the artwork problem in §5.

**Reuse.** `crates/tendy-core/src/lib.rs` supplies `Frame`, `Buttons`, `Machine`, the state container and
`Capability`; the app supplies the pacer, settings, menu and the model-picker pattern already used for the
Game Boy's console setting. Detection extends `crates/tendy-detect/src/extension.rs` and its signature
module. Nothing else exists to reuse: no 4-bit CPU, no segment renderer.

## 3. Detection

### 3.1 The file

A Game & Watch dump is the raw MCU ROM: no header, no magic, no container. `.gnw` is a TendyEmu-defined
extension for exactly that; `.bin` stays refused because it belongs to no system. The extension is the
primary claim; a size-and-CRC test confirms it.

| model | id | MCU | ROM bytes | CRC-32 |
|---|---|---|---|---|
| Ball | AC-01 | SM5A | 1,856 | `ac94e6e4` |
| Flagman | FL-02 | SM5A | 1,856 | `cc7a99e4` |
| Vermin | MT-03 | SM5A | 1,856 | `f8493177` |
| Fire | FR-27 | SM5A | 1,856 | `f4c53ef0` |
| Judge | IP-15 | SM5A | 1,856 | `f6ed6f62` |
| Donkey Kong | DK-52 | SM510 | 4,096 | `5180cbf8` |

The six rows above are the SM5A/SM510 set the core was proved on. S6 adds the ten SM511 models below; with
them the build runs sixteen.

| model | id | MCU | ROM bytes | CRC-32 |
|---|---|---|---|---|
| Pinball | pinball | SM511 | 4,096 | `d29dab34` |
| Safe Buster | safe-buster | SM511 | 4,096 | `231d358d` |
| Mario's Cement Factory | marios-cement-factory | SM511 | 4,096 | `b2ae4596` |
| Snoopy | snoopy | SM511 | 4,096 | `893bd7e3` |
| Popeye | popeye | SM511 | 4,096 | `f9a2f181` |
| Donkey Kong Jr. | donkey-kong-jr | SM511 | 4,096 | `a2cd5a91` |
| Mario's Bombs Away | marios-bombs-away | SM511 | 4,096 | `11d18a48` |
| Mickey Mouse | mickey-mouse | SM511 | 4,096 | `39dd864a` |
| Super Mario Bros. | super-mario-bros | SM511 | 4,096 | `0dff3b12` |
| Climber | climber | SM511 | 4,096 | `2adcbd6d` |

Accepted sizes are 1,856, 2,048 and 4,096 bytes — the three program-ROM sizes the dumped library uses; the
128/256-byte melody images that accompany some SM511 titles are a second file and are out of v1. A file in
that size set with a known CRC opens on its model; a file in that set with an unknown CRC opens the model
picker, because homebrew and re-dumps exist.

### 3.2 Refusals and notices

| case | text |
|---|---|
| `.gnw` outside the three program-ROM sizes | `refused: <file> is not a Game & Watch dump (expected 1,856, 2,048 or 4,096 bytes)` |
| unknown CRC, user cancels the picker | `refused: <file> is a Game & Watch dump but the model is unknown` |
| model outside the sixteen | `refused: <model> is not implemented in this build (sixteen models in v1)` |
| no extension, no signature | `refused: not a recognised ROM (<file>)` |
| archive with several `.gnw` members | existing archive rules, unchanged |

The picker lists the sixteen implemented models first, then every other model in the table as disabled rows with
"not in this build", so a user with a 1984 dump learns why it will not run without reading a changelog.

## 4. Input mapping

| console | logical | notes |
|---|---|---|
| Game A | `A` (bit 4) | primary action |
| Game B | `B` (bit 5) | second action, where the model has one |
| Time | `SELECT` (bit 11) | clock display, as printed on the case |
| Left / Right | `LEFT` / `RIGHT` (bits 2, 3) | multi-position levers surface as three zones: left, centre, right |
| ACL | the app's reset action | not a pad button; it is the reset pin |

No new button bits. A model that reads four directions uses the same four bits; a model with one lever uses
left/right only. The core exposes the raw input matrix through `set_buttons`; the mapping above is the
default and is documented per model in the device table.

## 5. Display, artwork and sound

**The native picture is the latch.** The program writes segment data to the LCD latches; the panel shows it
until the next write. The core keeps the latch bytes as the source of truth and composes a canvas from a
per-device segment map:

- single-screen models: 640×480 RGBA;
- dual-screen models (Donkey Kong): 480×720, top panel above bottom panel;
- each segment is a rectangle or a small polygon in a clean-room map, drawn in a dark red-black LCD palette
  with a faint "off" ghost so the panel reads as a panel;
- `frame_checksum()` hashes the **latch bytes**, so a pin does not move when the painter changes.

**Artwork: what the user supplies, and what we do not ship.** MAME's Game & Watch SVGs are external files
that travel in the ROM set, 56–530 KB each; the source tree carries no licence text for them, so they are
not vendored, not downloaded and not required. The user supplies the MCU dump and nothing else. Our sixteen
segment maps (six SM5A/SM510, ten SM511) are authored from product photographs and the LCD grid; they are
approximations of the printed panel, good enough to play, and they are ours. The ten SM511 maps are
first-pass clean-room sketches and may be refined from better photographs. A later slice may accept a
user-supplied backdrop image drawn behind the same map, for people who want the original inlay; that is a
feature, not a dependency.

**Sound.** One-bit output, toggled by the program; the core mixes it to 48 kHz mono and the app pans it
centre. SM511's tone generator and melody controller are in v1; a melody image is a second file and is out
of v1, so the ten SM511 models run on their program ROM alone.

**Timing.** The MCU runs at 32.768 kHz; the panel has no refresh clock. v1 paces at 60 Hz and runs 546 MCU
clocks per frame (32,768 / 60). The image is the latch, so a different pace produces the same picture; the
pace exists for input latency and the app's frame loop, not for the hardware.

## 6. v1 scope

**In:** SM5A, SM510 and SM511 cores; sixteen devices (the six SM5A/SM510 titles plus the ten SM511s); `.gnw`
detection, CRC table and model picker; segment renderer with per-device maps; 1-bit sound; save states;
menu, status and input mapping.

| excluded | why |
|---|---|
| SM512 and melody images | SM512 is a different part; a melody image is a second file and no shippable dump carries one; SM511's tone generator is in |
| the 2020 colour units and the Anniversary/Club Nintendo reissues | ARM-based, colour LCD, different machine; a separate system if ever |
| Mini Classics, Russian clones, Tiger R-Zone | different silicon and panels; not the same machine |
| the rest of the driver's models | table work, one slice per ten models once the core is stable |
| MAME SVG artwork, printed inlays | no licence; user-supplied backdrop is the later feature |
| link play | these are single-player toys; no link cable exists |

## 7. Contract needs

| change | detail |
|---|---|
| `SystemKind` | new variant `GameAndWatch`; tag `"GNW "`; `key()` = `gnw`; `display_name()` = `Game & Watch`; `legacy_state_magic()` = `None` |
| settings | `gnw.model` (string id, e.g. `ball`), shown as a picker; per-model display size comes from the table |
| `Buttons` | none new; `set_buttons` carries A, B, SELECT, LEFT, RIGHT |
| `Capability` | none new; the segment canvas is a normal `Frame` |
| `tendy-detect` | `Format::Gnw`; `.gnw` in the extension table; CRC probe in the signature module |
| battery | none; `battery_extension()` = `None` |
| states | tag `"GNW "`, container v2, CRC-32; model id inside the blob |
| `Machine` methods | none new |

## 8. Save state

| section | SM5A | SM510 | SM511 |
|---|---|---|---|
| registers, PC, stack, flags | 32 | 32 | 32 |
| RAM (65 or 128 nibbles, two a byte) | 33 | 64 | 64 |
| LCD latch (SM510/511's latch is LCD RAM) | 10 | — | — |
| melody block (image flag, divisor, sequencer) | — | — | 8 |
| model id (16 bytes, NUL padded) | 16 | 16 | 16 |
| padding and CRC-32 | 5 | 8 | 8 |
| **total** | **96** | **120** | **128** |

Rewind on: 96–128 bytes per frame is still the cheapest state in the fleet.

## 9. Acceptance tests

Deviation, item 7: no public Game & Watch test ROM exists, so there is nothing to name, and none
is needed — the CPU is small enough to test from assembled opcodes written in the test.

| test | proves |
|---|---|
| `detects_ball_by_crc` | `.gnw` + 1,856 + `ac94e6e4` → Ball |
| `unknown_crc_opens_the_picker` | unknown dump is not silently guessed |
| `refuses_a_16k_file` | size gate and wording |
| `sm5a_alu_and_branch` | arithmetic, carry, branch, stack |
| `sm5a_segment_latch` | writes land in the latch and the map lights the right segment |
| `sm510_page_and_bank` | SM510 program-page and RAM-page behaviour |
| `dk_two_panels_compose` | 480×720 frame, top and bottom independent |
| `beeper_toggles_at_48k` | 1-bit output reaches audio |
| `state_round_trips_96` | container, tag, model id |
| `an_sm510_state_is_the_core_s_own_bytes_plus_the_frame` | the 120-byte SM510 state round trip |
| `an_sm511_state_is_the_core_the_melody_block_and_the_frame` | the 128-byte SM511 state carries the melody block |
| `gnw_opens_from_the_menu` | detection → core → first frame |
| `an_sm511_model_opens_from_the_model_row` | the picker opens an SM511 dump and reaches its first frame |
| `melody_rom_plays` | the SM511 tone generator plays the bytes a melody image holds |
| `a_resumed_sm511_state_matches_an_uninterrupted_run` | the 128-byte state resumes exactly where it was |
| `user_dump_runs_600_frames` | gated by `GNW_ROM`; manual, not committed |

The user-supplied dump test uses the same harness as the NES/SNES gated tests: no ROM in the repo, a clear
skip message, and a pin only when the environment variable is set. It is not a CI gate.

## 10. Performance

All figures are on the reference host (AMD Ryzen 7 5800X3D, 32 GiB, Windows 11), release profile.

| target | figure | method |
|---|---|---|
| CPU | 100 × real time = 3.3 M MCU clocks/s | `cargo test --release -p tendy-gnw --test perf -- --nocapture` |
| whole frame | 600 frames (10 s of console time) in **≤ 1 s** | one frame per 546 clocks |
| renderer | a 640×480 canvas in **≤ 1 ms** | S3 benchmark |

These are generous because the machine is 32 kHz; the only realistic risk is a per-segment allocation in
the painter.

## 11. Licence census and route

| source | measure | licence (verified) | how verified | use |
|---|---|---|---|---|
| MAME SM5xx CPU device sources | 1,856 lines, eight files | BSD-3-Clause | `license:BSD-3-Clause` header in every file | **port** with notice |
| MAME Game & Watch driver | 12,663 lines with header | BSD-3-Clause | driver header says so | read for machine facts and CRCs; device tables rewritten |
| MAME Game & Watch SVGs | 56–530 KB each | none in the source tree | sizes in the ROM-set listings; no licence file | **do not ship** |
| the sixteen machine ROMs | 1,856–4,096 bytes | Nintendo, all rights reserved | not in any repo | user-supplied only |

**Recommended route:** port the three CPU cores (SM5A, SM510, SM511) as a small `tendy-gnw` module set,
keeping the BSD-3 text and the `copyright-holders:hap` line in `THIRD-PARTY-NOTICES.md`; write the sixteen
device tables from photographs and the documented common/segment wiring, not from the driver's SVG element
ids. The driver is read as a data source for model names, ROM sizes and CRCs — facts — not copied as code.

The provenance gate gets the project name and one path-keyed allowance for the ported CPU files. No firmware,
ROM or artwork ships.

## 12. Slices

| id | delivers | named test | depends on | weeks |
|---|---|---|---|---|
| S1 | `.gnw` detection, CRC table, model picker, refusals | `detects_ball_by_crc` | — | 1 |
| S2 | SM5A core, RAM, LCD latch, beeper | `sm5a_alu_and_branch` | S1 | 2 |
| S3 | segment renderer + Ball, Flagman, Vermin, Fire, Judge maps | `sm5a_segment_latch` | S2 | 1–2 |
| S4 | SM510 core, page/bank, Donkey Kong dual panel | `dk_two_panels_compose` | S3 | 2 |
| S5 | states, app integration, status, gated dump test | `gnw_opens_from_the_menu` | S4 | 1 |
| S6 | SM511 melody + ten more models | `melody_rom_plays` | S4 | 1–2 |
| S6b | the SM511 in the machine: its state block, the Model row and the sixteen-model wording | `a_resumed_sm511_state_matches_an_uninterrupted_run` | S5, S6 | 1 |

S3 is the estimate risk: five segment maps in one slice is optimistic if each needs a photo study. Split it
by device if the first two take more than a week.

## Open questions

- **Six devices or ten?** Settled: sixteen. S6's table carries the ten SM511s and §3.2's picker lists
  them all beside the six SM5A/SM510 models. See `docs/DECISIONS.md`, 2026-12-12.
- **User-supplied SVG backdrop in v1?** Recommended: no; it drags in a renderer and a licence question.
- **Approximate segment maps acceptable?** Recommended: yes for v1, stated in the UI as "clean-room panel";
  exact maps need a teardown.
- **SM510 4 KiB parts**: recommended: treat 4,096 as valid for any SM510 model, since Donkey Kong proves the
  part exists; the CRC table decides the model.
- **`.gnw` name**: recommended: keep it; a raw dump with a system-specific extension is clearer than `.bin`.
