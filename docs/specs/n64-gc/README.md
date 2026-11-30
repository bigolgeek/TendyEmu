# Nintendo 64 and GameCube — spec set

Status: **spec, v1 · approved 2026-11-30: D1 = A (N64 only, MIT/Apache), D2–D5 as recommended · no code**.

## Verdict

- **N64 is buildable in the current MIT/Apache binary.** ares (ISC) is the only complete permissive
  N64 core; parallel-rdp (MIT) the only permissive RDP. The port is roughly one GBA-sized core.
- **GameCube is not buildable without a licence change.** No permissive GC core exists; Dolphin
  (GPL-2.0-or-later) is the only complete one, at about 430,000 lines.
- **N64 is about 27,000 lines** (ares' own N64 code, all files); **GC is about 430,000**, more than
  twice the whole of TendyEmu today (182,381 lines).
- **The foundation lands once**: one `SystemKind` bump, one input contract, one state-container
  version, one size policy.
- **The owner decides D1–D5.** D1 decides whether GameCube is on the roadmap at all.

## Systems

| system | today | after this spec | file extensions |
|---|---|---|---|
| Game Boy / Color / Super Game Boy | yes | yes | `.gb` `.gbc` `.sgb` |
| Game Boy Advance | yes | yes | `.gba` `.agb` |
| NES / Famicom | yes | yes | `.nes` `.unf` `.unif` `.fds` `.qd` `.nsf` |
| Super NES | yes | yes | `.sfc` `.smc` `.swc` `.fig` |
| Nintendo 64 | no | **yes** | `.z64` `.v64` `.n64` `.rom` |
| GameCube | no | **no** — only if a permissive core appears | `.iso` `.gcm` |

## Decision table (owner gate)

| id | decision | cost, one line | recommendation |
|---|---|---|---|
| **D1** | Licence route | **A:** keep MIT/Apache, port ares (ISC) and parallel-rdp (MIT); N64 only. **B:** GPL-3.0, vendor gopher64 (N64) and Dolphin (GC); both systems, public promise broken. **C:** MIT/Apache, drop GC. | **A** — chosen 2026-11-30; `04` finds no permissive GC route. |
| **D2** | N64 level | **HLE-first:** RSP behaviour and RDP in Rust; two audio paths. **LLE:** run RSP microcode; accurate, slower to first light. | **HLE-first**, with a narrow RSP boundary for a later LLE lane. |
| **D3** | N64 renderer | **Software:** headless-testable, no GPU dependency, slower. **parallel-rdp on Vulkan:** fast, MIT, needs a Vulkan surface and C++ bridge. **OpenGL RDP:** new work, no supplied code. | **Software first**; parallel-rdp as the speed lane once the RDP boundary is pinned. |
| **D4** | GC timing | **Defer:** no permissive core. **After N64:** only if D1 = B or a permissive core appears. **Now:** forces D1 = B. | **Defer**; revisit after S10. |
| **D5** | Size policy | **Keep** the 64 MiB archive-entry cap (an N64 ROM fits exactly; a 1.36 GiB GC disc never does). Add a proposed 1.5 GiB direct-file guard for disc images; refuse disc images inside archives. | **Keep the cap**; add the guard only when GC is scheduled. |

D1 blocks code. D2–D5 shape slices and can be taken later without rework.

## Slices

One to two weeks each, each with a named test. Issues are filed after the gate.

| id | title | depends on | size | issue |
|---|---|---|---|---|
| F1 | Contract: `SystemKind`, `Buttons`, analog input, container v2 — `system_tags_round_trip` | — | M | TBD |
| F2 | Detection: N64 and GC signatures, refusals — `detects_three_n64_byte_orders` | F1 | S | TBD |
| F3 | Rewind policy and state-size guard — `state_over_64_mib_is_refused` | F1 | S | TBD |
| S1 | N64 detection and byte-order normalisation | F2 | S | TBD |
| S2 | R4300i interpreter and IPL3 boot | S1 | L | TBD |
| S3 | Memory map, PI, cartridge reads | S2 | M | TBD |
| S4 | VI and software framebuffer | S3 | M | TBD |
| S5 | AI and RSP HLE audio | S4 | M | TBD |
| S6 | RSP HLE graphics and software RDP | S5 | L | TBD |
| S7 | Controllers, Controller Pak, Rumble Pak | S4 | M | TBD |
| S8 | Cartridge saves | S3 | M | TBD |
| S9 | Save states and rewind measurement | S6, S8 | M | TBD |
| S10 | Front-end wiring and refusal screens | S9 | S | TBD |
| G1 | GC feasibility spike (a gate) | F1 | M | TBD |
| G2 | PowerPC recompiler | G1 passes | L | TBD |
| G3 | Flipper/TEV software renderer | G2 | L | TBD |
| G4 | DVD, disc header, FST | G2 | M | TBD |
| G5 | IPL boot, memory cards, pads | G4 | M | TBD |
| G6 | VI output and manual user test | G5 | M | TBD |

## Reading order

| file | settles |
|---|---|
| [01-foundation.md](01-foundation.md) | contracts, all 29 `Machine` methods, input, states, rewind, performance, rendering, detection, failures, SPEC amendment |
| [02-nintendo-64.md](02-nintendo-64.md) | N64 detection, hardware, scope, saves, audio, tests, slices |
| [03-gamecube.md](03-gamecube.md) | why GC cannot be borrowed, what a core must do, IPL, discs, tests, slices |
| [04-borrowing-and-licence.md](04-borrowing-and-licence.md) | census, what "borrow" means, Route B priced |

## Not in this spec

Wii or later Nintendo hardware; N64 64DD, Transfer Pak, GB tower, VRU, Randnet keyboard; GC
broadband adapter, Game Boy Player, modem adapter; netplay, texture packs, RetroAchievements,
cheats, TAS, debugger rows for the new cores; RVZ/WIA/CISO containers; any IPL, boot ROM, BIOS or
game image; Android, iOS or the mobile build.

## Open questions

All four were answered on 2026-11-30 with the gate (D1 = A); the recommendations were taken.

- **N64 rewind starts off while the four current systems keep 10 s.** Taken: yes; rewind is measured
  per system, not promised per system.
- **Is GC wanted if it costs a GPL-3 switch?** Taken: no; GC waits for a permissive core.
- **Keep the 64 MiB archive cap?** Taken: yes.
- **Is a ported ares file vendored source or first-party with a notice?** Taken: vendored, one census
  section.
