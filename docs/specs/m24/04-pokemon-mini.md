# 04. Pokémon Mini

**Status:** spec, v1 · **Depends on:** `00-foundation.md` · **Size:** M (~11k EST, S1–S9)
**Route:** port PokeMini (GPL-3.0-or-later, legal from the release after 0.3.0); ship the 4 KiB FreeBIOS, so
no user firmware is required.

A keychain console with a real 8-bit CPU, a 4 KiB BIOS, 4 KiB of RAM, a 96×64 monochrome LCD with a hardware
scrolling controller, three timers, a real-time clock, an infrared link and a shake sensor. It is the only
system in M24 whose BIOS problem is already solved by free software.

## 1. Verdict and size

1. **Build it.** The survey's "free BIOS" entry is literal: FreeBIOS removes the firmware wall that would
   otherwise make this a three-way negotiation.
2. **Port, don't clean-room.** PokeMini is the only complete reference, it is GPL-3.0-or-later, and the
   relicensing decision makes the port legal for the release after 0.3.0.
3. **The LCD controller is the risk, not the CPU.** The S1C88 is a known 8-bit core; the programmable
   refresh controller, with its tile map, scroll and 72 Hz event, is where the bugs will be.
4. **v1 excludes the link.** The IR port needs two instances and a protocol; a single console is complete
   without it.
5. **Cost M, ~11k, nine slices.** The boundary case is real: 10.96k sits just over 10k, so the estimate is
   M, not S.

**Survey size, re-checked.** The survey's 18,273 is a close file-set count of the emulator's sources.
Recounted from the checked-out tree: **17,798 lines of C plus 3,985 lines of headers = 21,783**; the 475-line
gap is which table and header files were counted, not a different code base. 0.6 × 18,273 = **10,964**,
labelled EST. Tier M (10k–30k), lower half. The port is a translation of ~21.8k C lines into a smaller Rust
core, so the estimate is not "the C size plus a rewrite".

| evidence | measure |
|---|---|
| PokeMini emulator sources | 17,798 lines of C + 3,985 of headers = 21,783 |
| FreeBIOS | 4,096 bytes, built from the bundled assembly |
| PokeMini example ROMs | five, 8,793–19,968 bytes, GPL-3.0-or-later |
| survey estimate | ~11.0k (EST, 0.6 × 18,273) |

## 2. What the machine is

| part | what it is | v1 need |
|---|---|---|
| CPU | Epson S1C88, 8-bit CISC at 4 MHz; A and B, 16-bit HL/IX/IY, SP, PC, an 8-bit bank register, flags; the reset vector is the word at `$0000` of the BIOS | interpreter, all opcodes, the banked addressing modes |
| BIOS | 4 KiB at `$0000-$0FFF`; reset takes the PC from the word at `$0000`, so the BIOS always runs first | FreeBIOS shipped; a user BIOS may override |
| RAM | 4 KiB at `$1000-$1FFF` | full size |
| I/O | 256 bytes at `$2000-$20FF`: keys, timers, RTC, IR, PRC, audio, EEPROM | the registers v1 uses; IR registers as read-only stubs |
| cartridge | `$2100-$1FFFFF`, up to 2 MiB, mirrored by a power-of-two mask; the header lives inside the image at `$2100` | full window, size mask |
| LCD | 96×64 monochrome, driven by the PRC (programmable refresh controller): tile map, scroll, ~72 Hz refresh event | pixel-exact output at ~72 Hz |
| audio | one piezo driven by a 1-bit PWM; Timer 3 sets the pulse, a volume multiplier scales it | mix to 48 kHz mono |
| timers | three 8-bit timers with prescalers off the 4 MHz clock; a 32.768 kHz timebase; a real-time clock with second resolution | all three, RTC, interrupts |
| keys | D-pad, A, B, C, Power; plus a shake sensor | six buttons and shake |
| link | two infrared transceivers | out of v1 |
| storage | 8 KiB serial EEPROM for saves | full 8,192-byte body |

Sources: `pokemon-mini.net` documentation (cartridge, CPU, hardware pages), the PokeMini project's hardware
notes and FreeBIOS, and the S1C88 family documentation. The 4 MHz figure is confirmed in the timer and audio
prescaler tables of the emulator sources; the ~72 Hz refresh is the PRC's own event, and one
logical frame is 55,634 cycles on that page's own measurement.

**Reuse.** `crates/tendy-core/src/lib.rs` for `Frame`, `Buttons`, `Machine`, the state container, CRC-32 and
FNV-1a; `crates/tendy-detect/src/extension.rs` and its signature module for the extension and marker tables;
the app for the pacer, settings, menu, audio ring, `BootRom` path and battery path. No existing crate covers
an S1C88 or a PRC.

## 3. Detection

### 3.1 Evidence

A `.min` image is the whole 21-bit address space from `$0000`, so file offset equals CPU address: the first
`$2100` bytes are the region the BIOS, RAM and registers overlay, and the cartridge header begins at file
offset `$2100`. The header is `$D0` bytes and its fields are fixed by the BIOS:

| offset | bytes | field | test |
|---|---|---|---|
| `$2100` | 2 | cartridge marker | `MN` in every image tested; the public cartridge page says `PM` — supporting evidence, not required |
| `$2102` | 6 | reset location | a U-load plus a long jump; required |
| `$2108`…`$21A3` | 6 each | 26 interrupt entries: PRC frame copy, PRC render, timers 2/1/3, 32/8/2/1 Hz, IR, shake, power, the four keys, cartridge | required only for an enabled source |
| `$21A4` | 8 | `NINTENDO` | required for a licensed cartridge |
| `$21AC` | 4 | game code | optional |
| `$21B0` | 12 | title, zero-padded | optional |
| `$21BC` | 2 | `2P` | optional |
| `$21BE` | 18 | reserved, zero | optional |

Code normally starts at `$21D0`, right after the header.

The size gate is exact: the emulator rejects images at or below `$2100` and above `$200000`. A valid image
is therefore **8,449 to 2,097,152 bytes**. The ROM is mirrored with a power-of-two mask, so non-power-of-two
images up to 2 MiB are legal and the mask is rounded up.

Extensions: `.min` for the cartridge; `.minc` for the colour-map augmentation is recognised and refused in
v1. Signature beats extension; the conflict notice applies with the system names swapped.

### 3.2 Refusals

| case | text |
|---|---|
| `.min` at or below `$2100` | `refused: <file> is cut short (Pokémon Mini image under 8,449 bytes)` |
| `.min` over 2 MiB | `refused: <file> is too large for a Pokémon Mini cartridge (2 MiB maximum)` |
| header valid, no `NINTENDO` mark | opens; status line `Pokémon Mini (unlicensed header)` |
| no marker and no `NINTENDO` mark | opens by extension; status line `Pokémon Mini (header not recognised)` |
| `.minc` | `refused: <file> is a Pokémon Mini colour map; colour maps are not supported yet` |
| no extension, no signature | `refused: not a recognised ROM (<file>)` |

The unlicensed-header notice is deliberate: homebrew and test images may omit Nintendo's mark, and refusing
them would lock out the very ROMs used for testing. The size gate and the 2 MiB ceiling are the only hard
refusals; a `.min` in range always opens, with a notice if its header is thin.

## 4. Boot and firmware

**The user supplies nothing.** FreeBIOS is a 4 KiB, GPL-3.0-or-later BIOS built from the assembly that ships
with the emulator project. It is vendored as source plus a prebuilt 4,096-byte image:

- `crates/tendy-pm/bios/freebios.asm` — the assembly, with its header and licence notice;
- `crates/tendy-pm/bios/freebios.bin` — 4,096 bytes, checksum pinned in a test;
- `THIRD-PARTY-NOTICES.md` — GPL-3.0-or-later attribution.

The reset path is fixed by the CPU: at hard reset the S1C88 loads PC from the 16-bit word at `$0000`, which
is the BIOS entry. The BIOS initialises the hardware, checks the cartridge header and jumps through the
cartridge's vector table at `$2102`. A user who owns a dump of the original BIOS may point the existing
`BootRom` setting at it; the core prefers that file when present.

The BIOS is 4 KiB and the RAM is 4 KiB; there is no firmware paging and no boot delay to fake.

## 5. v1 scope

**In:** S1C88 interpreter with banked addressing; 4 KiB BIOS + 4 KiB RAM + 256 B I/O; PRC output at 72 Hz
(tile map, scroll, 1-bit panel); three timers, RTC and interrupts; six keys and the shake sensor; PWM audio;
8 KiB EEPROM saves; states; detection and refusals; FreeBIOS bundled.

| excluded | why |
|---|---|
| IR link | needs two instances, a transport and a protocol; no single-console feature depends on it |
| `.minc` colour maps | an augmentation file, not a cartridge; its own format and a palette UI |
| 2-player / netplay | follows the link |
| cheat devices, overclock, debugger, TAS | features, not the machine |
| original Nintendo BIOS | never shipped; user-supplied through the existing boot-ROM setting only |

**Display.** The core renders 96×64 RGBA at 3× (288×192) so the app's integer scaling has a clean source;
the native bitmap is 768 bytes and the pin hashes that, not the RGBA. There is no colour.

**Audio.** One PWM channel from Timer 3, scaled by the volume multiplier; mixed to 48 kHz mono, centred in
the app's stereo ring.

## 6. Contract needs

| change | detail |
|---|---|
| `SystemKind` | new variant `PokemonMini`; tag `"PM  "`; `key()` = `pm`; `display_name()` = `Pokemon Mini` |
| `Buttons` | none new: A → `A`, B → `B`, C → `X`, Power → `START`, shake → `L`; D-pad as usual |
| `Capability` | none new; no link row in v1, no RTC row (the clock just ticks) |
| `tendy-detect` | `Format::PokemonMini`; `.min` (and `.minc` as a refused format) in the extension table; cartridge-marker probe at `$2100` (accept `MN` or `PM`) |
| battery | `battery_extension()` = `eep`; 8,192-byte body |
| boot ROM | reuses `Capability::BootRom`; default is the bundled FreeBIOS |
| states | tag `"PM  "`, container v2, CRC-32 |
| `Machine` methods | none new; `tick_rtc` drives the real-time clock, `set_buttons` carries shake on `L` |

## 7. Save-state composition

| section | bytes |
|---|---|
| S1C88 registers, PC, SP, BR, flags, IRQ state | 64 |
| RAM | 4,096 |
| I/O registers (timers, RTC, PRC, audio, EEPROM controller, keys) | 256 |
| LCD bitmap (96 × 64 bits) | 768 |
| PRC internal state (tile map pointer, scroll, rate) | 128 |
| timer and RTC counters | 64 |
| EEPROM controller state | 16 |
| pad and shake latch | 8 |
| header/CRC/padding | 32 |
| **total** | **5,432** |

The EEPROM **contents** are not in the state: they are the battery body, saved separately as the 8 KiB
`.eep`, so a state restore does not roll back a save. Rewind on; 5.4 KiB is cheap.

## 8. Acceptance tests

### 8.1 ROMs and their licences

| ROM | bytes | licence | use |
|---|---|---|---|
| FreeBIOS 1.3 | 4,096 | GPL-3.0-or-later (header calls it freeware) | boot test; shipped |
| `bouncing.min` | 11,968 | GPL-3.0-or-later (PokeMini examples) | sprites, keys, frame pin |
| `framebuffer.min` | 9,624 | GPL-3.0-or-later | direct LCD writes, frame pin |
| `mapview.min` | 11,664 | GPL-3.0-or-later | PRC tile map and scroll |
| `sound_tst.min` | 19,968 | GPL-3.0-or-later | PWM audio reaches the mixer |
| `template/main.min` | 8,793 | GPL-3.0-or-later | boot, reset, exit path |

The examples are committed under `crates/tendy-pm/tests/roms/` with a `README` naming the source and the
licence; they are homebrew, not Nintendo cartridges. A user's commercial `.min` is run manually and never
committed.

### 8.2 Named tests

| test | proves |
|---|---|
| `detects_bouncing_min` | size, `MN` at `$2100`, signature order |
| `refuses_a_short_min` | the `$2100` gate and its wording |
| `freebios_checksum` | the bundled 4,096-byte image is the one the notices describe |
| `freebios_boots_to_the_cartridge` | reset vector, BIOS validation, jump through `$2102` |
| `prc_draws_96x64` | tile map, scroll, 72 Hz event |
| `s1c88_banked_addressing` | BR/HL modes and the flag rules |
| `timers_and_rtc_tick` | three timers, 32.768 kHz timebase, RTC second |
| `keys_and_shake_irq` | A/B/C/Power/D-pad plus shake on `L` |
| `pwm_audio_drains_48k` | sound example reaches the ring without clipping |
| `eeprom_round_trips_8k` | battery body through the app path |
| `state_round_trips_5k` | container, tag, CRC, EEPROM excluded |
| `pm_opens_from_the_menu` | detection → core → first frame |

### 8.3 Pins

FNV-1a 64 over the 768-byte LCD bitmap after 600 frames (8.33 s of console time at 72 Hz), one pin per
example ROM, in `crates/tendy-pm/tests/pins.txt`. Recorded at S4. The sound example's pin is over the LCD, not
the audio buffer; audio is checked by rate and non-silence.

## 9. Performance

All figures are on the reference host (AMD Ryzen 7 5800X3D, 32 GiB, Windows 11), release profile.

| target | figure | method |
|---|---|---|
| CPU | 2 × real time = 8 M S1C88 cycles/s | `cargo test --release -p tendy-pm --test perf -- --nocapture` |
| whole frame | 600 frames in **≤ 4 s** | 55,634 cycles per frame (pokemon-mini.net PRC page; 72 Hz is approximate) |
| PRC | 96×64 at 72 Hz with scroll | S4 benchmark |

The CPU is the only budget that matters; the panel is 6,144 pixels. If the interpreter misses, the cause is
per-instruction decoding, not the PRC.

## 10. Licence census and route

| source | measure | licence (verified) | how verified | use |
|---|---|---|---|---|
| PokeMini emulator | 21,783 lines of C and headers | **GPL-3.0-or-later** | `LICENSE` plus the "either version 3 … or later" clause in the source headers | **port** with notices |
| FreeBIOS | 4,096 bytes + assembly | GPL-3.0-or-later; header says freeware | `freebios` header and repository licence | **ship** with notices |
| PokeMini example ROMs | five, 8,793–19,968 bytes | GPL-3.0-or-later | repository headers | **commit** as test data |
| Nintendo BIOS | 4 KiB | all rights reserved | never in any repo | user-supplied only |
| Pokémon Mini cartridge ROMs | up to 2 MiB | Nintendo, all rights reserved | never in any repo | user-supplied only |

**Recommended route:** port the emulator's core modules — CPU, memory/I/O, PRC/LCD, timers/RTC, audio, EEPROM
and the cartridge loader — into `crates/tendy-pm`, keeping the GPL-3.0-or-later text and the authors' notices
in `THIRD-PARTY-NOTICES.md`. Drop the platform layers (SDL, Windows, libretro) and the debugger UI; they are
not the machine. The port is legal under the 2026-12-11 decision for the release after 0.3.0; until that
release the code stays on a branch, exactly as the licence task's rule requires.

The provenance gate gets the project name and one path-keyed allowance for the ported modules. The FreeBIOS
and the example ROMs are third-party assets, not emulator code, and get asset notices instead.

## 11. Slices

| id | delivers | named test | depends on | weeks |
|---|---|---|---|---|
| S1 | `.min` detection, header probe, refusals, `.minc` refusal | `detects_bouncing_min` | — | 1 |
| S2 | S1C88 interpreter, banked addressing, flags | `s1c88_banked_addressing` | S1 | 2 |
| S3 | memory map, BIOS, FreeBIOS boot, cartridge mask | `freebios_boots_to_the_cartridge` | S2 | 1–2 |
| S4 | PRC/LCD, tile map, scroll, 72 Hz, frame pins | `prc_draws_96x64` | S3 | 2 |
| S5 | timers, RTC, interrupts | `timers_and_rtc_tick` | S2 | 1–2 |
| S6 | keys, shake, power | `keys_and_shake_irq` | S2 | 1 |
| S7 | PWM audio, volume, 48 kHz mix | `pwm_audio_drains_48k` | S3 | 1 |
| S8 | EEPROM, battery, save UI | `eeprom_round_trips_8k` | S2 | 1 |
| S9 | states, app integration, menu/status | `state_round_trips_5k` | S4, S8 | 1 |

S2 and S4 carry the estimate. If the S1C88 interpreter runs long, S3 slips; if the PRC's scroll is
undocumented in places, S4 slips and the opening scope drops to the tile map without scroll.

## Open questions

- **Ship FreeBIOS by default, or ask first?** Recommended: ship it; it is GPL, it boots homebrew, and the
  user can override with their own dump. No prompt.
- **Commit the example ROMs?** Recommended: yes, they are GPL homebrew and they make the suite runnable
  offline; the alternative is a network fetch in CI, which is worse.
- **C on `X` or on `Y`?** Recommended: `X`; the SNES already uses `Y` for its left face button and the
  mapping stays legible.
- **RTC from the host clock or a fixed epoch?** Recommended: host clock through `tick_rtc`, with the console's
  own counters in the state; games that only need a ticking clock work, and a pin can freeze time.
- **IR link in v1?** Recommended: no; it is a second-instance feature and no single-player title needs it.
