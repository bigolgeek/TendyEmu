# M24 — five new systems, four add-ons

Status: **draft; owner approval of `00-foundation.md` §9 is the gate.** Specs only, no code.

## Verdict

Nine systems are buildable now that the licence is GPL-3.0-or-later. Seven have a core to
port; the Sufami Turbo and Satellaview boards are clean-room, so the work is integration and
accuracy, not invention. The GameCube is the one route gate, so its spike runs first, in
parallel with the cheapest work. The add-ons prove the contract changes before a new CPU
lands, and the six shipped binaries — FreeBIOS and five example ROMs — are listed in
`00-foundation.md` §8.4.

## Systems today and after

| system | today | after M24 | size | route |
|---|---|---|---|---|
| Game Boy, Game Boy Advance, NES, Super NES | ship | ship, add-ons attached | — | unchanged |
| Nintendo 64 | ships | plus 64DD | — | unchanged |
| Virtual Boy | no | yes | 6,008 lines, S | port VirtualFriend (MIT) |
| Game & Watch | no | six devices | 7,598 + 1,856, S | port MAME SM5xx (BSD-3) |
| Pokemon Mini | no | yes | 10,964, M | port PokeMini (GPL-3.0+) |
| Nintendo DS | no | DS mode; DSi later | 13,921, M | port NooDS (GPL-3.0+) |
| GameCube | no (D1 = A) | yes, one disc | XL, vendored | vendor gecko (GPL-3.0) |
| Add-ons | no | four | 0.6k-2.5k each, S | port ares/mGBA, else clean-room |

## Decisions

| # | decision | options and cost | recommendation |
|---|---|---|---|
| 1 | Build the GameCube? | in, 4-6 months after a spike; out, saves the largest block | **in**, spike first; if S1 misses, ship eight systems |
| 2 | One release or two? | one, 8-11 months; two, small systems in ~3 months, DS/GC after | **two**: the contract is proven early |
| 3 | Port or clean-room? | port where a compatible core exists; clean-room for Sufami Turbo, Satellaview and 64DD containers | **port**, per SPEC principle 3, with notices |
| 4 | DS JIT in v1? | interpreter, 15.5 weeks; JIT, +4-6 weeks and code-gen surface | **interpreter**; 120.65 M instr/s is the pass mark |
| 5 | Virtual Boy default | anaglyph, side by side, one eye | **anaglyph**; side by side for capture |
| 6 | Game & Watch breadth | six devices, 8-10 weeks; ten, +2-3 weeks | **six**, Donkey Kong included for the dual panel |

## Build order

1. **F1-F5** contract, detection order, gate and notice changes; **GC.S1** starts the same day,
   because a failed spike must be known before DS begins.
2. **VB.S1-S10** first among cores: stereo, a second D-pad and a 339 KiB state exercise every
   contract change once.
3. **GW**, **PM** and the add-on groups in parallel with DS's CPU work; they share no files.
4. **DS.S1-S10** after F1-F5; **DS.S11** only if DSi belongs in this phase.
5. **GC.S2-S11** only if S1 passes; S3-S8 are independent after S2 and can run two at a time.
6. **F6** last: the app sweep, the notice regeneration and the full scrub run.

## Slices

File-local ids carry a system prefix; `A1`-`D4` are the add-on groups. Size is the file's own
unit: weeks for VB/G&W/PM/DS, M/L for the GameCube, S for the add-ons.

| id | slice | depends on | size | issue |
|---|---|---|---|---|
| F1 | core contract | — | 1 | TBD |
| F2 | detect skeleton | F1 | 1 | TBD |
| F3 | pictures, input, storage | F1 | 1 | TBD |
| F4 | scrub gate: `PORTED` | F1 | 1 | TBD |
| F5 | licence script, notices | F4 | 1 | TBD |
| F6 | app sweep, docs | all | 2 | TBD |
| A1 | Sufami header, bank map | — | S | TBD |
| A2 | Sufami SRAM, saves | A1 | S | TBD |
| A3 | Sufami detection, refusals | A1 | S | TBD |
| A4 | Sufami base cartridge | A1, A3 | S | TBD |
| B1 | Satellaview MCC, memories | — | S | TBD |
| B2 | Satellaview BIOS boot | B1 | S | TBD |
| B3 | Satellaview pack, saves | B1 | S | TBD |
| B4 | Satellaview registers, detection | B2 | S | TBD |
| C1 | e-Reader sensor, DMA | — | S | TBD |
| C2 | e-Reader dot grid | C1 | S | TBD |
| C3 | e-Reader flash, `scan_card` | C1 | S | TBD |
| C4 | e-Reader 1200 DPI spike | C2 | S | TBD |
| D1 | 64DD geometry, formats | — | S | TBD |
| D2 | 64DD ASIC, mecha | D1 | S | TBD |
| D3 | 64DD IPL boot | D2 | S | TBD |
| D4 | 64DD write-back, saves | D1, D3 | S | TBD |
| VB.S1 | detection, header | — | 1 | TBD |
| VB.S2 | V810 interpreter | VB.S1 | 2 | TBD |
| VB.S3 | bus, WRAM, timer | VB.S2 | 1-2 | TBD |
| VB.S4 | VIP buffers, maps | VB.S3 | 2 | TBD |
| VB.S5 | objects, column table | VB.S4 | 1-2 | TBD |
| VB.S6 | stereo presentation | VB.S4 | 1 | TBD |
| VB.S7 | VSU, resampling | VB.S3 | 1-2 | TBD |
| VB.S8 | pad, cart RAM | VB.S2 | 1 | TBD |
| VB.S9 | states, rewind | VB.S6, VB.S8 | 1 | TBD |
| VB.S10 | app integration | VB.S9 | 1 | TBD |
| GW.S1 | `.gnw` detection, CRC | — | 1 | TBD |
| GW.S2 | SM5A core, LCD | GW.S1 | 2 | TBD |
| GW.S3 | segment renderer | GW.S2 | 1-2 | TBD |
| GW.S4 | SM510, Donkey Kong | GW.S3 | 2 | TBD |
| GW.S5 | states, app | GW.S4 | 1 | TBD |
| GW.S6 | SM511 melody | GW.S4 | 1-2 | TBD |
| PM.S1 | `.min` detection | — | 1 | TBD |
| PM.S2 | S1C88 interpreter | PM.S1 | 2 | TBD |
| PM.S3 | memory map, FreeBIOS | PM.S2 | 1-2 | TBD |
| PM.S4 | PRC, LCD | PM.S3 | 2 | TBD |
| PM.S5 | timers, RTC | PM.S2 | 1-2 | TBD |
| PM.S6 | keys, shake | PM.S2 | 1 | TBD |
| PM.S7 | PWM audio | PM.S3 | 1 | TBD |
| PM.S8 | EEPROM, saves | PM.S2 | 1 | TBD |
| PM.S9 | states, app | PM.S4, PM.S8 | 1 | TBD |
| DS.S1 | `tendy-arm` core | — | 2 | TBD |
| DS.S2 | skeleton, direct boot | DS.S1 | 1.5 | TBD |
| DS.S3 | memory, DMA, IRQ | DS.S2 | 2 | TBD |
| DS.S4 | cart, SPI, touch | DS.S3 | 1.5 | TBD |
| DS.S5 | 2D engines | DS.S3 | 1.5 | TBD |
| DS.S6 | 3D geometry | DS.S5 | 1.5 | TBD |
| DS.S7 | 3D rasterizer | DS.S6 | 1.5 | TBD |
| DS.S8 | sound, microphone | DS.S3 | 1 | TBD |
| DS.S9 | split, layouts, states | DS.S4, DS.S5, DS.S8 | 1.5 | TBD |
| DS.S10 | accuracy, perf gate | DS.S7, DS.S9 | 1.5 | TBD |
| DS.S11 | DSi mode | DS.S10 | 2 | TBD |
| GC.S1 | feasibility spike | — | M | TBD |
| GC.S2 | `GcMachine` | GC.S1 | L | TBD |
| GC.S3 | detection, loader | GC.S2 | M | TBD |
| GC.S4 | disc images | GC.S3 | M | TBD |
| GC.S5 | memory cards | GC.S2 | M | TBD |
| GC.S6 | four pads | GC.S2 | M | TBD |
| GC.S7 | audio | GC.S2 | M | TBD |
| GC.S8 | present path | GC.S2 | M | TBD |
| GC.S9 | IPL, boot menu | GC.S3 | S | TBD |
| GC.S10 | states, multi-disc | GC.S2, GC.S5 | M | TBD |
| GC.S11 | front end | GC.S3-GC.S10 | S | TBD |

Totals as the files price them: add-ons 16 slices, all S; VB 12-15 weeks; G&W 8-10; Pokemon
Mini 11-13; DS 15.5 (17.5 with DSi); GameCube four to six months if GC.S1 passes. Eight to
eleven months in one release, or about three and six in two.

## What the owner must approve

`00-foundation.md` §9: SPEC.md §1, §3, §4 and §10 grow to nine systems, four add-ons, eleven
extensions, five refusals and a per-extension archive cap. The licence moved on 2026-12-11
and needs no new approval.
