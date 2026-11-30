# 03. GameCube

**Status:** spec, v1 · **Depends on:** `01-foundation.md` · **Gated by:** `04` and D1/D4.
**Size:** M for the feasibility spike, L for each build slice after it.

## 0. Verdict

**No permissively licensed GameCube core exists.** Dolphin (GPL-2.0-or-later, aggregate GPL-3.0)
is the only complete implementation. The Rust projects are GPL-3.0 (gecko) or carry no detected
licence (lazuli: all rights reserved); rustcube is Apache-2.0 on paper but a 44-star work in
progress, not a core.

| project | language | licence | usable in MIT/Apache? | measured size |
|---|---|---|---|---|
| Dolphin | C++ | GPL-2.0-or-later (aggregate GPL-3) | **no** | 2,060 files, 15,125,183 bytes ≈ 430,000 lines in `Source/Core` (sources and headers only) |
| gecko | Rust | GPL-3.0 | no | not measured here |
| lazuli | Rust | none detected | **no** (all rights reserved) | not measured here |
| rustcube | Rust | Apache-2.0 | yes on paper, but a WIP toy | not measured here |

Dolphin's `Source/Core` is **about 430,000 lines**, more than twice the whole of TendyEmu today
(182,381). That is the scale before any licence question is asked.

| route | buys | costs | verdict |
|---|---|---|---|
| **A. From documentation, MIT/Apache** | a core written from YAGCD, Nintendo's architecture guide and WiiBrew; no borrowed code | Gekko recompiler, Flipper/TEV, DSP, DVD, IPL boot: G2–G6, each L. The schedule is a guess; the only measured comparator is Dolphin's 430,000 lines | the only route compatible with D1 = A |
| **B. GPL-3 and vendor Dolphin** | 430,000 lines of complete GC (and Wii) emulation | the app becomes GPL-3.0; the public promise in `SPEC.md` §6 breaks; MIT/Apache consumers cannot embed TendyEmu; source distribution becomes mandatory | honest only if GC matters more than the licence |
| **C. MIT/Apache, drop GC** | nothing to build | GameCube never ships | **recommended** until G1 passes under A |

A and C are the same licence decision; A is C plus a spike. B is a different product.

## 1. What a core must do

| part | what it is | what it forces |
|---|---|---|
| Gekko | PowerPC 750CXe derivative; Nintendo documents 485 MHz, the console reports 486,000,000 Hz; paired-singles SIMD, 32 + 32 KiB L1, 256 KiB L2 | a **recompiler**: 486 MHz × 1.2 = 583.2 M instructions/s, out of reach for an interpreter |
| Flipper | 162 MHz; 16-stage TEV combiner (4 inputs, 1 output per stage); 2 MiB embedded 1T-SRAM framebuffer/Z-buffer; 1 MiB texture cache; 24-bit Z | a TEV renderer and an embedded-memory model; the EFB is not ordinary RAM |
| DSP | 81 MHz 16-bit DSP, 64 ADPCM channels at 48 kHz; 8 KiB instruction RAM + 8 KiB ROM, 8 KiB data RAM + 4 KiB ROM | audio HLE with the game's microcode; no fixed channel names |
| ARAM | 16 MiB DRAM at 81 MHz on an 8-bit bus | a separate 16 MiB DMA-driven space |
| DVD | CAV drive, 1,459,978,240 bytes per disc, 128 ms average access | a disc reader and a timing model that does not stall the CPU |
| memory card | 512 KiB, 2 MiB or 8 MiB, 8 KiB sectors, two slots | a card image format and per-slot persistence |
| controllers | four ports, analog stick, analog L/R, rumble | the input contract in `01` §3 |

Sources: YAGCD (`https://hitmen.c02.at/files/yagcd/`), Nintendo's *GameCube Architecture Guide*
(2001), WiiBrew for disc headers.

## 2. IPL

The IPL (Initial Program Loader, or boot ROM) is a **2 MiB mask ROM** at `0xFFF00000`, whose first
bytes are a copyright message naming Nintendo and ArtX. Dolphin's IPL device maps 2 MiB, fonts
included; YAGCD's memory map shows only the 1 MiB boot window at `0xFFF00000`, so 2 MiB is the
device's number, not the map's. It is copyrighted firmware, not a distributed file.

- **User-supplied only.** Never shipped, bundled or downloaded; one path in Settings ▸ GameCube.
- **No IPL, no core.** `refused: GameCube needs an IPL file that Nintendo owns; add your own in Settings ▸ GameCube`.
- **Never a test fixture.** Tests build a synthetic 2 MiB zero image only to prove the refusal and
  the size check; nothing asserts anything about the real IPL.
- **Legally:** a copyrighted boot program, like a Game Boy boot ROM. The existing `BootRom`
  capability already models a user-supplied file.

Sources: YAGCD, *IPL*; Nintendo's *GameCube Architecture Guide*.

## 3. Detection

| check | offset | value | result |
|---|---|---|---|
| GameCube magic | `$001C` | `C2 33 9F 3D` | GameCube disc |
| Wii magic | `$0018` | `5D 1C 9E A3` | **refused**, named as Wii |
| disc ID | `$0000` | 6 ASCII bytes (ID, game code, region, maker) | identity |
| region | `$0003` | one byte | 60/50 Hz |

**Verified 2026-11-30** at `https://wiibrew.org/wiki/Wii_Disc`: the disc-header table gives `0x018`
= Wii magic `0x5D1C9EA3` and `0x01C` = GameCube magic `0xC2339F3D`, and states each is zero on the
other media. A synthetic 0x20-byte header with the GC word passes; one with the Wii word is refused.

| format | rule |
|---|---|
| `.iso`, `.gcm` | raw disc, GC magic; a trimmed image is accepted and the FST offsets are trusted |
| Wii disc | refused by name |
| RVZ, WIA, CISO | refused: Dolphin containers, and reading them means using GPL code |
| an archive entry over 64 MiB | refused by the archive cap; a 1.36 GiB disc never fits |
| a file shorter than the FST claims | refused as truncated |

## 4. v1 scope

**In:** raw `.iso`/`.gcm` with a user-supplied IPL; Gekko recompiler; Flipper/TEV software renderer;
DSP HLE audio; ARAM; DVD, disc header, FST and DOL load; two memory card slots; four pads; save
states tagged `"GC  "` with rewind off.

| excluded | why |
|---|---|
| Wii discs | different hardware and a much larger scope; refused by magic |
| RVZ, WIA, CISO | Dolphin containers; implementing their readers means GPL code |
| broadband adapter, modem adapter | networking with no local test path |
| Game Boy Player | needs a GBA core on the joybus; a separate feature |
| netplay, texture packs, cheats, TAS, debugger | features, each its own spec |
| field-accurate 480i | v1 composites both fields into one 640×480 RGBA frame |

## 5. Save states

| section | bytes |
|---|---|
| main RAM | 25,165,824 |
| ARAM | 16,777,216 |
| EFB (framebuffer/Z-buffer) | 2,097,152 |
| texture cache | 1,048,576 |
| DSP RAM | 24,576 |
| registers and card state | about 4,096 |
| **estimate** | **about 45.1 MB** |

An estimate from the hardware sizes, not a measurement; G5 replaces it. Tag `"GC  "`, container v2.
**Rewind is off:** 45.1 MB plus a 1.23 MB picture leaves two snapshots in the 128 MiB ring, a
twentieth of a second. `01` §4.4 hides the row whenever depth is under 30.

## 6. Performance

- CPU: **1.2 × 486 MHz = 583.2 M instructions/s**, measured by
  `cargo run --release -p tendy-spike-ppc -- --seconds 10` on the reference machine in `01` §5.
  A recompiler is mandatory; an interpreter cannot approach this.
- Frame: at 1.2× realtime, a 60 Hz frame must complete in **≤ 13.9 ms**, and the TEV must produce
  640×480 within it. Measured over 600 frames by the core's own frame counter.
- G1 is the gate: boot a user's own disc to its first VI frame and sustain 1.2× for 60 s. If it
  fails, stop and record the number; do not start G2.

## 7. Acceptance tests

Without a user's own disc and IPL, a GC core cannot be proved to run a game. What CI can prove:

| test | proves | needs |
|---|---|---|
| `detects_the_gamecube_magic` | a synthetic 0x20-byte header with `C2339F3D` is a GC disc | nothing |
| `refuses_the_wii_magic` | the Wii word is refused by name | nothing |
| `refuses_rvz_wia_ciso` | the three containers are refused before any read | nothing |
| `refuses_without_an_ipl` | a GC disc with no IPL path gives the refusal, not a crash | nothing |
| `accepts_a_trimmed_image` | an FST past the file end is refused; one inside is accepted | a synthetic image |
| `memory_card_round_trips` | a blank 512 KiB card formats and survives save/load | nothing |
| `state_size_is_measured` | the state is within 64 MiB and reports its size | a built core (G5) |

**Manual user tests only:** boot a retail disc to its first frame; TEV output against the user's own
console or capture; DSP audio; DVD seek timing; any compatibility list. A manual test records a
local frame checksum in the user's settings folder, never in the repo: the picture derives from
copyrighted data, and committing its checksum is a provenance problem even without the bytes.

No public GameCube hardware-test suite with a permissive licence is known to this spec. If one is
found, it joins this table after its licence is checked; until then the loader tests are the whole
automated surface.

## 8. Slices

| id | delivers | pass mark / test | size |
|---|---|---|---|
| G1 | feasibility spike: IPL path, disc header, first frame from a user disc | boots the user's disc to the first VI frame and sustains ≥ 1.2× for 60 s; if not, stop and record the number | M |
| G2 | PowerPC recompiler | ≥ 583.2 M instructions/s (`01` §5) | L |
| G3 | Flipper/TEV software renderer | 640×480 in ≤ 13.9 ms | L |
| G4 | DVD, disc header, FST, DOL | `reads_the_fst_of_a_user_disc` (manual disc; automated on a synthetic image) | M |
| G5 | IPL boot, memory cards, four pads | `memory_card_round_trips`, `state_size_is_measured` | M |
| G6 | VI output and the manual test | `gamecube_opens_from_the_menu` plus the user's own disc | M |

G1 is a gate, not a build: one week of spike against six L slices, so the owner sees a measured
number before paying for G2–G6. Its output is frame time, instruction rate and yes/no.

## Open questions

- **If G1 fails, which route?** Recommended: C, drop GameCube; not B.
- **Would GPL-3 be acceptable if GC is the only reason?** Recommended: no; the licence is a product
  feature and one console does not buy it back.
- **Is a trimmed `.iso` the normal file?** Recommended: yes; accept any length the FST fits in.
- **One card image shared across slots, or one per slot?** Recommended: one per slot; the hardware
  has two independent slots and games detect a card per slot.
