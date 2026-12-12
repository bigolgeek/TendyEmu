# M24 spec set review (review leg, qa)

Date: 2026-12-11. Scope: the eight files in `docs/specs/m24/` (README, 00-foundation, 01-06),
checked against the product brief, the systems survey, the live repo at HEAD `952986b`, and the
upstream licence sources. Read-only audit; nothing in the specs was changed, nothing committed.

Method: read all eight files end to end; re-ran the provenance gate (4/4 pass); re-verified every
licence from the upstream repository or raw licence text (`gh api`, raw fetch); re-checked ~30
hardware/format claims against the cited public documents (GBATEK, fullsnes, WiiBrew, YAGCD,
Sacred Tech Scroll, MAME sources, the 64DD Programming Manual, en64 wiki, Data Crystal);
re-checked code-backed claims against the repo. Line-count censuses were **not** re-measured.

## Verdict

PASS. Every borrowable reference checked out as borrowable, so no leg's route is blocked. The
contract, detection order, state composition and slice graphs reconcile across the eight files.
Two wrong numbers and six confusing items below should be fixed before build starts; none blocks
a decision the owner already made.

## Findings

### 1. The `.ndd` image size mixes up hex and decimal
- Where: `01-addons.md:374` (`| .ndd | exactly 0x3DEC800 (64,802,816) bytes |`).
- What each side says: the spec pairs the hex constant with a decimal figure. 0x3DEC800 is
  64,931,840 bytes (64.93 MB); 64,802,816 is 0x3DD8000. The two quoted numbers differ by 129,024.
- How the owner notices: any loader slice (D1) that hardcodes either literal rejects every
  legitimate RAM-disk dump, or accepts files truncated by 126 KiB; the arithmetic error is easy to
  copy into the size gate.
- Severity: WRONG RESULT.
- Rule: one canonical constant (0x3DEC800 = 64,931,840), decimal derived by conversion in one
  place, and a test that pins the constant.

### 2. The save-state version baseline in the foundation is wrong on four of five values
- Where: `00-foundation.md:90` (`| states.rs version | Gb/Gba/Nes 9, Snes/N64 5 | new variants 1 |`).
- What each side says: the row states today's per-core format versions; the code says gb = 10,
  gba = 14, nes = 13, snes = 15 (only n64 = 5 is right). Verified by grepping STATE_VERSION in
  each core crate and the container `VERSION = 2` in `tendy-core/src/state.rs`.
- How the owner notices: the "new variants 1" decision survives, but the row misinforms the
  release-1 compatibility discussion and any migration planning built on it.
- Severity: WRONG RESULT.
- Rule: numbers quoted from code carry the command that produced them in the row's own column.

### 3. The ARAM row gives ARAM a CPU address no document and no reference source supports
- Where: `06-gamecube.md:131` (`| ARAM | 16 MiB at $7E00_0000, 8-bit bus, DMA-only |`).
- What each side says: the spec anchors the 16 MiB auxiliary RAM at that address. YAGCD's memory
  map and the Copetti GameCube analysis both state the bus is not CPU-addressable at all (DMA
  only, reached through the ARAM DMA registers), and a full-text code search of the vendored
  reference (ioncodes/gecko) finds no 0x7E000000 anywhere.
- How the owner notices: slice GC.S2 wires an ARAM window nobody can reach; when a game streams
  audio, the debugger shows traffic on the DMA registers only, and the phantom window is dead.
- Severity: CONFUSING.
- Rule: drop the address; describe ARAM via its real access path (ARAM DMA registers), or name
  the core's own internal mapping if one exists.

### 4. The GC state composition's DSP row does not sum
- Where: `06-gamecube.md:294` (`DSP: IRAM + IROM + DRAM + coefficients + 16 MiB ARAM | 16,806,400`).
- What each side says: the listed parts (8 KiB IRAM + 8 KiB IROM + 8 KiB DRAM + 4 KiB coefficients
  + 16 MiB ARAM, all confirmed by YAGCD) add up to 16,805,888; the row's total is 512 bytes more
  than the parts. The file's grand totals (53,522,944 / 70,300,160) do check out against the row.
- How the owner notices: whoever implements the state section counts the parts, gets 16,805,888,
  and either pad-hunts or mis-sizes the DSP section by 512 B.
- Severity: CONFUSING.
- Rule: name the unlisted 512-byte component (if the reference serializer has one) or fix the total.

### 5. The Virtual Boy port estimate has two values in two files
- Where: `README.md:19` ("6,010 lines") vs `02-virtual-boy.md:24` ("0.6 x 10,013 = 6,008").
- What each side says: the overview table quotes 6,010; the leg file computes 6,008 from the same
  measurement. Leg E's contradiction sweep (13 edits, listed in REPORT-E.md) did not catch this one.
- How the owner notices: the release-1 sizing table and the acceptance gate disagree about the
  budget by two lines; a later slice bound to "the README number" drifts from the leg file.
- Severity: CONFUSING.
- Rule: the leg file owns its number; the README echoes it verbatim.

### 6. "FreeBIOS is the only binary this project ships" contradicts the ASSETS list
- Where: `README.md:11` and `README.md:152` vs `00-foundation.md:307-308`.
- What each side says: the README says one binary ships; the foundation's ASSETS list ships
  FreeBIOS **and the five Pokemon Mini example ROMs** (each with licence and SHA-256).
- How the owner notices: the provenance gate and the third-party script get six binaries while
  the overview promises one; the mismatch surfaces the first time an asset inventory is diffed.
- Severity: CONFUSING.
- Rule: README defers to the ASSETS list ("six binaries, all listed in 00-foundation ASSETS").

### 7. The 64DD slice names a "PI domain 3" that neither the hardware nor the code has
- Where: `01-addons.md:402` ("a third domain, and DOM2_LAT/PWD/PGS/RLS are already the right
  shape") and `01-addons.md:476` (slice D3 "PI domain 3, media path").
- What each side says: the spec says the disk drive hangs off a third PI domain. The hardware has
  exactly two BSD domain config registers, and `crates/tendy-n64/src/pi.rs` implements exactly
  two (`dom1`, `dom2`, lines 127-169); its own range check maps `$0500_0000-$05FF_FFFF` (where the
  spec places the DD registers at 01:391) to dom2. The same paragraph even reuses DOM2's registers.
- How the owner notices: slice D3 either adds a phantom third domain config or reuses dom2 while
  the spec text says otherwise; both readers are confused by one sentence.
- Severity: CONFUSING.
- Rule: call it PI dom2 with DD-specific timing; delete "domain 3".

### 8. The DS licence census names SkyEmu's notice for a file that is melonDS-derived
- Where: `05-ds.md:455` (`| SkyEmu | MIT | LICENSE, Copyright 2021 Skyler Saleh | ROM database, vendored |`).
- What each side says: the census row ties the vendored ROM database to SkyEmu's own copyright
  notice. The database file itself (`src/nds_rom_database.h` upstream) carries a melonDS-team MIT
  header: "relicensed by the melonDS team ... Copyright (c) 2016-2022 melonDS team". The entry
  count on the row (6,779) is exact; the notice column is the problem.
- How the owner notices: the vendored file ships with the wrong attribution; a GPL-project audit
  flags the missing melonDS notice long after the slice landed.
- Severity: CONFUSING.
- Rule: the census names the notice of the actual file vendored, not just the repo's LICENSE.

### 9. The Pokemon Mini frame period is a naive division, not the documented value
- Where: `04-pokemon-mini.md:219` ("55,556 cycles per 72 Hz frame").
- What each side says: 55,556 is 4 MHz divided by 72. The sources the leg cites give
  4,000,000 / 55,634 (the PRC page's own overflow figure) and the MAME driver's 55,640.
- How the owner notices: the perf budget derived from it is 0.15% optimistic; nothing breaks, but
  the number fails the "every number traces" rule it sits under.
- Severity: COSMETIC.
- Rule: quote 55,634 (and mark 72 Hz as approximate, as the source itself does).

### 10. Two files exceed the brief's word bands after the reconciliation edits
- Where: `01-addons.md` (4,040 words vs the brief's 2,500-4,000 band for leg A) and
  `06-gamecube.md` (6,008 words vs the 4,000-6,000 band for leg D).
- What each side says: both legs' own reports declared in-band counts; leg E's cross-file edits
  (CardScan/DiskImage numbering, Buttons/Capabilities widening) pushed both files just over.
- How the owner notices: the sizing contract of the spec set (bands kept the legs comparable)
  quietly breaks; future "the brief said" arguments get fuzzier.
- Severity: COSMETIC.
- Rule: trim the band offenders by the overage, or the owner waives it explicitly.

### 11. Item 7 of the brief's content checklist is met only in the negative for three files
- Where: `01-addons.md` (acceptance uses own synthetic bytes), `03-game-and-watch.md`
  (documents that no public test ROM exists), `06-gamecube.md` (synthetic DOL and GX tests).
- What each side says: the brief asks each file to "name each test ROM / homebrew and its
  licence"; 02, 04 and 05 do exactly that, while 01, 03 and 06 use synthetic fixtures and give
  their reasons. Defensible, but the files do not flag the deviation from the checklist.
- How the owner notices: a reviewer applying the checklist line-by-line marks three files
  incomplete without reading the reasoning.
- Severity: COSMETIC.
- Rule: one sentence per file stating "no public test ROM exists for X; synthetic fixtures are
  used, so item 7's naming requirement is empty".

## Spot-checks that verified (sample of ~30)

DS: unit code $03 DSi-only, sound channel makeup ("16x PCM8/PCM16/IMA-ADPCM, 6x PSG-Wave,
2x PSG-Noise"), 656 KiB VRAM, 248 KiB 3D memory (104K/144K), logo checksum CF56 (GBATEK,
verbatim); FreeBIOS licence text (BSD-2-Clause, (c) 2013 Gilead Kutnick, `drastic_bios_readme.txt`)
verified in the freebios repo; NooDS file header "version 3 ... or later" verified; SkyEmu table
counted: exactly 6,779 entries.
VB: VSU six channels (five wave + one noise), 10-bit stereo at 41,700 Hz, WRAM 200 us settle +
eight dummy reads (Sacred Tech Scroll and its official discussions).
G&W: Ball 1,856 B `ac94e6e4`, DK-52 4,096 B `5180cbf8`, per-file BSD-3-Clause header, exactly 176
ROM_START entries in the MAME driver (fetched and counted).
PM: header at $2100 with "MN" / "NINTENDO" / "2P", 26 six-byte IRQ slots to $21A3, cart window
$2100-$1FFFFF with mirrors above $200000, S1C88 4 MHz, 96x64 at ~72 Hz, 8 KiB EEPROM (MAME's
I2C 24C64), 4 KiB BIOS (Data Crystal, pokemon-mini.net, MAME pokemini.cpp, vbcc start file).
Add-ons: Sufami internal title "ADD-ON BASE CASSETE" (sic) and "BANDAI SFC-ADX" signature (ares
source); e-Reader scanline window $0DFC0000-$0DFC0027, 40 bytes, first pixel in the LSB of the
last byte, DMA3 with count 0x80000014, 128 KiB flash `.sav` (GBATEK, verbatim); Satellaview
registers $2188-$2199, MCC at $5000, SRAM banks 10h-17h (fullsnes); 64DD geometry (1,175 tracks,
2 blocks, 90 sectors/85 data, 232 down to 112 bytes by zone) and the 64.45 MB capacity figure
(en64 wiki, 64DD Programming Manual).
GC: both disc magics and the region-letter byte at $0003 including R = Russia (WiiBrew); DSP at
81 MHz with 8K/8K/8K/4K memories; bus 162 MHz, CPU 486 MHz (YAGCD); memory-card 8 KiB blocks with
five system blocks (arithmetic closes: 64/256/1024 total blocks for 512 KiB/2 MiB/8 MiB); 8 M
cycles per frame at 60 Hz (486 MHz / 60).
Code claims: `SystemKind` five variants, `Capabilities` values 0-26, `Buttons` 17 bits, the legacy
magics ("GBST"/"GBAG"/"NESS"/"SNST", `tendy-core/src/lib.rs:81-84`), `MemoryCard`/`load_memory_card`,
`cart_identity`, `state_refusal`, the tendy-gba arm+thumb pair (699 + 620 = 1,319 lines), and the
`"GC  "` tag doc comment the foundation says exists (lib.rs:13) — all confirmed at HEAD `952986b`.

## Not tested

- Line-count censuses were not re-measured (Dolphin, the vendored Rust core and its path crates,
  NooDS, the MAME driver total, Pokemon Mini, the TendyEmu baseline). Licences were verified from
  upstream; the counts were not.
- BlocksDS and the gbe-plus test suite were verified at repo level (licence dirs/SPDX present);
  per-file headers inside them were not spot-checked line by line.
- No emulator was executed; this is a document review, not a runtime one.

## Summary (5 lines)

1. Verdict PASS: nine systems buildable as specced, no borrowable reference failed its licence.
2. Two WRONG RESULTs: the `.ndd` hex/decimal pair (01:374) and the state-version row (00:90).
3. Six CONFUSING items: ARAM address, DSP sum, 6,010 vs 6,008, "only binary", "domain 3",
   the melonDS notice behind the SkyEmu table.
4. Three COSMETIC notes: 55,556 cycles, two word-band overruns (01 by 40, 06 by 8), item-7 notes.
5. ~30 hardware/licence claims re-verified from upstream; sizes not re-measured; gate 4/4 green.
