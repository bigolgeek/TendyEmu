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
| Game & Watch | no | sixteen devices | 7,598 + 1,856, S; ten more in S6, +2-3 weeks | port MAME SM5xx (BSD-3) |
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
| 4 | DS JIT in v1? | interpreter plus the S1c per-instruction path, 16.5 weeks; ARM9 JIT (S1b), +2 weeks and a code-gen surface, for at most ~1.3x on today's path | **interpreter plus S1c**; 120.65 M instr/s stays the pass mark, and S1b is re-decided on S1c's measured figure |
| 5 | Virtual Boy default | anaglyph, side by side, one eye | **anaglyph**; side by side for capture |
| 6 | Game & Watch breadth | six devices, 8-10 weeks; ten, +2-3 weeks | **six**, Donkey Kong included for the dual panel |

Decision 6 was taken as six devices; `03-game-and-watch.md` §12's S6 slice already carried ten more
SM511 models, and #225 shipped them, so the build and the scope docs are sixteen (see
`docs/DECISIONS.md`, 2026-12-12).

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
| F1 | core contract | — | 1 | #188 |
| F2 | detect skeleton | F1 | 1 | #189 |
| F3 | pictures, input, storage | F1 | 1 | #190 |
| F4 | scrub gate: `PORTED` | F1 | 1 | #191 |
| F5 | licence script, notices | F4 | 1 | #192 |
| F6 | app sweep, docs | all | 2 | #193 |
| A1 | Sufami header, bank map | — | S | #194 |
| A2 | Sufami SRAM, saves | A1 | S | #195 |
| A3 | Sufami detection, refusals | A1 | S | #196 |
| A4 | Sufami base cartridge | A1, A3 | S | #197 |
| B1 | Satellaview MCC, memories | — | S | #198 |
| B2 | Satellaview BIOS boot | B1 | S | #199 |
| B3 | Satellaview pack, saves | B1 | S | #200 |
| B4 | Satellaview registers, detection | B2 | S | #201 |
| C1 | e-Reader sensor, DMA | — | S | #202 |
| C2 | e-Reader dot grid | C1 | S | #203 |
| C3 | e-Reader flash, `scan_card` | C1 | S | #204 |
| C4 | e-Reader 1200 DPI spike | C2 | S | #205 |
| D1 | 64DD geometry, formats | — | S | #206 |
| D2 | 64DD ASIC, mecha | D1 | S | #207 |
| D3 | 64DD IPL boot | D2 | S | #208 |
| D4 | 64DD write-back, saves | D1, D3 | S | #209 |
| VB.S1 | detection, header | — | 1 | #210 |
| VB.S2 | V810 interpreter | VB.S1 | 2 | #211 |
| VB.S3 | bus, WRAM, timer | VB.S2 | 1-2 | #212 |
| VB.S4 | VIP buffers, maps | VB.S3 | 2 | #213 |
| VB.S5 | objects, column table | VB.S4 | 1-2 | #214 |
| VB.S6 | stereo presentation | VB.S4 | 1 | #215 |
| VB.S7 | VSU, resampling | VB.S3 | 1-2 | #216 |
| VB.S8 | pad, cart RAM | VB.S2 | 1 | #217 |
| VB.S9 | states, rewind | VB.S6, VB.S8 | 1 | #218 |
| VB.S10 | app integration | VB.S9 | 1 | #219 |
| GW.S1 | `.gnw` detection, CRC | — | 1 | #220 |
| GW.S2 | SM5A core, LCD | GW.S1 | 2 | #221 |
| GW.S3 | segment renderer | GW.S2 | 1-2 | #222 |
| GW.S4 | SM510, Donkey Kong | GW.S3 | 2 | #223 |
| GW.S5 | states, app | GW.S4 | 1 | #224 |
| GW.S6 | SM511 melody | GW.S4 | 1-2 | #225 |
| PM.S1 | `.min` detection | — | 1 | #226 |
| PM.S2 | S1C88 interpreter | PM.S1 | 2 | #227 |
| PM.S3 | memory map, FreeBIOS | PM.S2 | 1-2 | #228 |
| PM.S4 | PRC, LCD | PM.S3 | 2 | #229 |
| PM.S5 | timers, RTC | PM.S2 | 1-2 | #230 |
| PM.S6 | keys, shake | PM.S2 | 1 | #231 |
| PM.S7 | PWM audio | PM.S3 | 1 | #232 |
| PM.S8 | EEPROM, saves | PM.S2 | 1 | #233 |
| PM.S9 | states, app | PM.S4, PM.S8 | 1 | #234 |
| DS.S1 | `tendy-arm` core | — | 2 | #235 |
| DS.S2 | skeleton, direct boot | DS.S1 | 1.5 | #236 |
| DS.S3 | memory, DMA, IRQ | DS.S2 | 2 | #237 |
| DS.S4 | cart, SPI, touch | DS.S3 | 1.5 | #238 |
| DS.S5 | 2D engines | DS.S3 | 1.5 | #239 |
| DS.S6 | 3D geometry | DS.S5 | 1.5 | #240 |
| DS.S7 | 3D rasterizer | DS.S6 | 1.5 | #241 |
| DS.S8 | sound, microphone | DS.S3 | 1 | #242 |
| DS.S9 | split, layouts, states | DS.S4, DS.S5, DS.S8 | 1.5 | #243 |
| DS.S10 | accuracy, perf gate | DS.S7, DS.S9 | 1.5 | #244 |
| DS.S11 | DSi mode | DS.S10 | 2 | #245 |
| GC.S1 | feasibility spike | — | M | #246 |
| GC.S2 | `GcMachine` | GC.S1 | L | #247 |
| GC.S3 | detection, loader | GC.S2 | M | #248 |
| GC.S4 | disc images | GC.S3 | M | #249 |
| GC.S5 | memory cards | GC.S2 | M | #250 |
| GC.S6 | four pads | GC.S2 | M | #251 |
| GC.S7 | audio | GC.S2 | M | #252 |
| GC.S8 | present path | GC.S2 | M | #253 |
| GC.S9 | IPL, boot menu | GC.S3 | S | #254 |
| GC.S10 | states, multi-disc | GC.S2, GC.S5 | M | #255 |
| GC.S11 | front end | GC.S3-GC.S10 | S | #256 |

Totals as the files price them: add-ons 16 slices, all S; VB 12-15 weeks; G&W 8-10; Pokemon
Mini 11-13; DS 16.5 (18.5 with DSi); GameCube four to six months if GC.S1 passes. Eight to
eleven months in one release, or about three and six in two.

## What the owner must approve

`00-foundation.md` §9: SPEC.md §1, §3, §4 and §10 grow to nine systems, four add-ons, eleven
extensions, five refusals and a per-extension archive cap. The licence moved on 2026-12-11
and needs no new approval.
