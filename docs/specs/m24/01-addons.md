# M24 leg A — add-on hardware

Status: **proposal, 2026-12-11**. Four add-ons for existing cores; no code, no commits. Basis:
the systems survey (§2 rows, §1 calibration — its MIT/Apache conclusions fall to the 2026-12-11
GPL switch), fullsnes, GBATEK, the n64brew and 64dd wikis.

All four are tier **S**. Deviation, item 7: no public add-on test ROM exists, so the fixtures are
synthetic and unnamed.

| add-on | host core | survey (EST) | reference (MEASURED) | firmware |
|---|---|---|---|---|
| Sufami Turbo | `tendy-snes` | ~0.5k | none separate; map only | base cartridge |
| Satellaview | `tendy-snes` | ~2k | snes9x 1,428 | BS-X BIOS |
| e-Reader | `tendy-gba` | ~1.5k | mGBA 1,661 | none (the ROM is the cartridge) |
| 64DD | `tendy-n64` | ~2.5k | ares 1,321 | IPL ROM, 3 regions |

Shared rule: **an add-on is hardware, not a system** — the host's `SystemKind`, detection order,
state tag and menu entry stay put.

## 1. Sufami Turbo (SNES)

### 1.1 Verdict

- A **memory map**, not a chip: no CPU, no encryption, no keys.
- 600 lines inside `tendy-snes`; no reference has a separable file to measure.
- Detection is a 14-byte string at offset 0 — decisive.
- Front-end cost: one firmware key, no new screen.
- Low risk: the adapter exists only when a mini cartridge was detected.

### 1.2 Detection

| input | test | outcome |
|---|---|---|
| any file | bytes 0..=13 are `BANDAI SFC-ADX` | mini cartridge, slot A |
| same file | `$36` ROM size in 128 KiB units, `$37` SRAM in 2 KiB units | pad and size |
| `.st` save | bytes 0..=14 are `SFC-ADX BACKUP` | adopt as that cartridge's SRAM |
| base cartridge | header `$FFC0`, title `ADD-ON BASE CASSETE`, map `$D5` = `$30` | **firmware** |
| anything else | none of the above | existing SNES path |

The ID is compared whole: a near-miss must not pass.

- `refused: Sufami Turbo mini cartridge needs the base cartridge — set "Firmware" for this game in Main menu > Emulation`
- `refused: not a Sufami Turbo cartridge (no SFC-ADX header)`

The second fires only for a file opened as a mini cartridge; ordinary SNES ROMs keep their
loader.

### 1.3 Hardware and reuse

| region | map | note |
|---|---|---|
| BIOS | `$00-$1F:$8000-$FFFF` | 256 KiB, always |
| cartridge A | `$20-$3F:$8000-$FFFF` | max 1 MiB, usually 512 KiB |
| cartridge B | `$40-$5F:$8000-$FFFF` | max 1 MiB |
| A's SRAM | `$60-$63:$8000-$FFFF` | max 128 KiB |
| B's SRAM | `$70-$73:$8000-$FFFF` | max 128 KiB |
| mirror | `$80-$FF` | same decode |

Header at offset 0: ID, title `$10`, vectors `$20-$2A`, ID3 `$30`, index `$33`, speed `$34`,
chipset `$35`, size `$36`, SRAM `$37`. The base cartridge's header sits at `$FFC0`, no
checksum.

Reuse: `crates/tendy-snes/src/bus.rs` (bank decode; the adapter's banks slot beside the MSU-1
arm, the precedent for an optional device answering an open window);
`crates/tendy-snes/src/cart/mod.rs` (`Cartridge` already carries ROM, SRAM, battery, save path
— a mini cartridge is a `Cartridge` with another map); `crates/tendy-snes/src/cart/header.rs`
(vector and title readers); `crates/tendy-detect` (the 14-byte test, so sweep and window agree).

### 1.4 v1 scope

**In.** Base cartridge as firmware; one or two mini cartridges; the map; per-slot SRAM; the
BIOS's reset path.

**Out.** Composite `.st` files: no public document fixes the layout, and a guess hands a game
the wrong bytes. Hot-swap: no hardware for it. SRAM at `$10-$1F:$5000`: the BS-X board, not
this adapter.

**Firmware.** The base cartridge (a Nintendo ROM); without it, the refusal above fires.

### 1.5 Contract

No `Machine` change. The title comes from the mini cartridge's header; slot B shows in the
status bar only. One firmware key, `sufami_turbo_base`. Saves `<game>-a.srm`, `<game>-b.srm`.
Detection: one rule ahead of the scorer, which would see a headerless 128 KiB image.

### 1.6 Save state and rewind

BIOS out, as the FDS BIOS is today. In: both SRAM chips (256 KiB worst case), the two header
copies the BIOS writes, the mirror latch. Rewind **on**.

### 1.7 Acceptance

| test | fixture | asserts |
|---|---|---|
| map | stub writing `$5A` to `$20:$8000` and trapping | byte in A; the same write to `$40:$8000` lands in B |
| SRAM | 8 KiB with the `SFC-ADX BACKUP` header | round-trip, header preserved |
| detection | 14-byte ID plus junk | detected; one byte changed → refused |
| base cartridge | 256 KiB with the documented title | firmware, not a game |

Pins: CRC32 of the 128 KiB image and the 8 KiB SRAM.

### 1.8 Performance

One compare per cartridge access, nothing per frame. Method: the SNES fixture, 3,600 frames,
with and without an adapter, p99 from the app. Pass: under 1%.

### 1.9 Licence census

| reference | what | licence, how verified | borrowable |
|---|---|---|---|
| snes9x | the map, inside its cart/memory-map code | non-commercial; API `NOASSERTION`, file read | **no** |
| ares | nothing — its SNES slot list has no such entry | ISC, file read | n/a |
| fullsnes | the map and header tables | documentation | n/a |

**Route: clean-room from fullsnes** — a dozen `match` arms and eight header fields.

### 1.10 Slices

| id | work | after | own test |
|---|---|---|---|
| A1 | header parser, bank map | — | map test |
| A2 | two SRAM chips, saves, adoption | A1 | SRAM round-trip |
| A3 | detection, refusals, status bar | A1 | detection test |
| A4 | base cartridge as firmware, boot | A1, A3 | base-cartridge test |

### 1.11 Open questions

- *One base cartridge per region?* One; a single revision circulated.
- *Load slot B with one game supplied?* Yes; the BIOS reads both headers.
- *Adopt a foreign save name?* No; our `-a`/`-b`, importing only via the header.

## 2. Satellaview (SNES)

### 2.1 Verdict

- A memory controller (MCC) plus a receiver register file: no CPU, no coprocessor.
- 0.6 × the 2,292 reference lines is ~1.4k; ~2k is safer because we also own the pack, the SRAM
  and the save format.
- v1 boots the BS-X BIOS to its menu and runs **FLASH data packs**, which need no broadcast.
- Out: reception, the broadcast clock, sound-link (§2.4).
- The BIOS is a Nintendo ROM; the refusal names it.

### 2.2 Detection

| input | test | outcome |
|---|---|---|
| BS-X BIOS | 1 MiB, header `$7FC0`, byte `$D6` = `$E5` | **firmware** |
| data pack | header base `$7FC0` or `$FFC0`; `base+$1A` = `$33`; `base+$18` in {`$20`,`$21`,`$30`,`$31`} | data pack |
| the same pack | checksum over `$0000-$FFAF` only, against `$FFDC`/`$FFDE` | notice, never a refusal |
| memory pack | 1 MiB, all `$FF`, no header | save file |
| ordinary LoROM/HiROM | header scores, no `$E5`, no `$33` | existing SNES path |

`$FFDA` is the only reliable marker a data pack carries, and its checksum treats `$FFB0-$FFDF`
as zero-filled. The generic check must learn the exception: the BIOS's downloader rewrites
`$FFD0-$FFDA`.

Refusal: `refused: Satellaview data pack needs the BS-X BIOS — set "Firmware" for this game in Main menu > Emulation`.

### 2.3 Hardware and reuse

| part | detail |
|---|---|
| MCC ports | `$0x:5000`, one bit each: bank selects; `$0C` FLASH reads at `$C0-$FF`, `$0D` writes, `$0E` apply |
| BIOS | 1 MiB LoROM, 32 KiB banks |
| PSRAM | 512 KiB at `$70-$77` |
| FLASH | 1 MiB at `$C0-$FF`, gated by the MCC bits |
| SRAM | 32 KiB at `$10-$1F:$5000-$5FFF` |
| receiver | stream 1 `$2188`-`$218D` (channel, queue size, status, 22-byte data, summary); stream 2 `$218E-$2193` |
| LED/status/control | `$2194`, `$2196`, `$2197` |
| memory pack | 1 MiB at `$C0-$FF`, writable — the 8 Mbit pack |

Reuse: `read_b_bus`/`write_b_bus` in `crates/tendy-snes/src/bus.rs` — `$2188-$2197` answers
`mdr` and swallows writes today; the BS-X device takes the window. `crates/tendy-snes/src/cart/mod.rs` for FLASH and SRAM.
`crates/tendy-snes/src/cart/chipset.rs`: `Chipset::Satellaview` already exists and parses
`$FFD6` = `$E5`; today it refuses, and the work is to make it a board. `crates/tendy-detect`
for `$33` and the checksum exception. ares `ares/sfc/slot/bsmemory` (ISC, 864 lines) if the
pack's header work outgrows a day.

### 2.4 v1 scope

**In.** BIOS boot and menu; FLASH data packs; the pack as a 1 MiB save; SRAM; MCC bits; the
register file with **queues that stay empty**.

**Out.** Reception: a broadcast network, and emulating it means shipping a schedule and stream
data no free file contains. The clock: same source, v1 reports the host clock. Sound-link: a
second console. Menu downloads: writes persist, but nothing arrives without a stream.

**Firmware.** BS-X BIOS. The pack is a save, blank on first use or the user's dump.

### 2.5 Contract

No `Machine` change. `Cartridge` gains a BS-X device and pack. One firmware key, `bsx_bios`.
Storage: `<game>.bsm` (1 MiB) and `<game>.srm` (32 KiB). Detection: `$E5` ahead of the generic
scorer, `$33` as a second rule, reachable from sweep and window.

### 2.6 Save state and rewind

BIOS out. In: pack (1 MiB), SRAM (32 KiB), MCC bits, registers, the two empty queues; tens of KiB
compressed, since the pack is mostly `$FF`. Rewind **on**.

### 2.7 Acceptance

| test | fixture | asserts |
|---|---|---|
| map | 1 MiB BIOS-shaped stub writing `$AA` to `$70:$0000`, reading `$2188` | PSRAM answers, register reads back |
| MCC | same stub toggles `$0C:5000`, reads `$C0:0000` | FLASH invisible until the bit is set |
| pack | 1 MiB with a pattern | writes land in the file |
| data pack | 128 KiB with `$33` at `+$1A`, checksum over `$0000-$FFAF` | detected, no false "checksum bad" |

Fixtures are our own 65816 bytes; no Nintendo code.

### 2.8 Performance

A `match` in the B-bus handlers and a slice for the pack. Method: the 3,600-frame SNES fixture
with a BS-X cartridge, p99 against the plain LoROM baseline. Pass: under 2%.

### 2.9 Licence census

| reference | what | licence, how verified | borrowable |
|---|---|---|---|
| snes9x | the board, its 1,428-line module | non-commercial; API `NOASSERTION`, file read | **no** |
| ares | the memory-pack slot, 864 lines | ISC, file read; no per-file SPDX line | yes |
| fullsnes | MCC map, register table, header quirks | documentation | n/a |

**Route: clean-room the MCC and registers; port the ares pack slot only if the header work
grows past a day.** snes9x's module is the closest in behaviour and the one we may not read.

### 2.10 Slices

| id | work | after | own test |
|---|---|---|---|
| B1 | MCC bits, four memories, the map | — | map test |
| B2 | BIOS boot as a board (`$E5` stops refusing) | B1 | stub BIOS reaches its entry |
| B3 | pack, SRAM, save files | B1 | pack round-trip |
| B4 | registers with empty queues, data-pack detection, checksum | B2 | data-pack test |

### 2.11 Open questions

- *Pack size?* 1 MiB — the 8 Mbit part; `$70-$77` is the console-side view.
- *Fake the "no signal" state?* No: empty queues and a status bit are the honest model.
- *Keep a foreign pack image as-is?* Yes, with a `.bak` copy.

## 3. e-Reader (GBA)

### 3.1 Verdict

- A GBA cartridge with an optical sensor: the work is **dot code and a register handshake**.
- The BIOS decodes; we present the 320×246 1-bit image the sensor would see, at its pace.
- 1.5k is right: 1,661 lines, mostly parsing we can port.
- v1 feeds `.raw` and `.bin` dumps to a real e-Reader ROM; photograph-and-fit is a later slice.
- No keys, no firmware: the ROM *is* the cartridge the user opens.

### 3.2 Detection

| input | test | outcome |
|---|---|---|
| `.raw` | 1,872 or 2,912 bytes (18 or 28 strips of 104), or a multiple | card scan |
| `.bin` | 1,344 or 2,112 bytes (28 or 44 strips of 48), or a multiple | card scan, un-interleaved |
| `.sav` by the ROM | 128 KiB | the flash, adopted as the save |
| e-Reader ROM | 8 MiB GBA image, header title `EREADER` | GBA path, card menu enabled |

Refusal: `refused: e-Reader card dump is 2,000 bytes — not a strip size (1,872 / 2,912 raw, 1,344 / 2,112 bin)`.

A card dump is not a cartridge: the picker routes it to the scan slot only while an e-Reader
runs.

### 3.3 Hardware and reuse

| part | detail |
|---|---|
| ROM / flash | 8 MiB software; 128 KiB flash: saved applications, calibration, per-block settings |
| sensor | 320×246, 1 bit per pixel, 1000 DPI |
| scanline | `$0DFC0000-$0DFC0027`, 40 bytes for 320 pixels, leftmost pixel in the LSB of the last byte |
| brightness | `$0DFC0028` onward, 0x30 entries over 8×6 blocks; darkest at `$0DFC0088`; boundaries `$0E00FF80-$0E00FFAF` |
| new-line flag | `$0E00FFB1` bit 1, mirrored at `$04000202` bit 13; cleared after the DMA |
| transport | DMA3, 40 bytes per line (`CNT = 0x80000014`); a slow copy misses lines |
| control | `$0DF80000` (unconnected), `$0DFA0000` (reset and stepper) |

Reuse: `crates/tendy-gba/src/cart.rs` (ROM, flash save, identity — a cart with registers);
the DMA engine, because the BIOS moves each line with DMA3 and the device must answer 40 bytes
without a stall; the open-bus arms for `$0DF80000`/`$0DFA0000`/`$0E00FF00`, inside the
cartridge window but past the ROM size.

Port target (MPL-2.0): the e-Reader module and its header, `src/gba/cart/ereader.c`, 1,661 lines.

### 3.4 v1 scope

**In.** `.raw` and `.bin` dumps; dot-grid synthesis (rebuild the dot pattern including sync
marks, let the BIOS decode); the scanline handshake; the flash save; writable intensity tables.

**Out.** 1200 DPI photographs: needs a dot-lattice fitter (pitch, phase, skew, threshold) and
a spike, pass mark 3 of 3 strips. Application management: the BIOS's job once flash is
writable. Link cable: two consoles, no free test. Calibration: the BIOS writes, we accept.

**Firmware.** None beyond the cartridge; a scan is data, not a key.

### 3.5 Contract

New `Machine` method `fn scan_card(&mut self, image: &[u8]) -> Result<ScanReport, ScanError>`;
`ScanError` names the size and the families, `ScanReport` carries strips, bytes and the title.
The default returns `ScanError::Unsupported`. `Capability::CardScan = 31` gates the menu row.
Front end: **File > Insert card scan…**, enabled
only for an e-Reader, plus a status-bar row. The e-Reader adds no `SystemKind` and no `Buttons`
bit. Flash save under `saves/`.

### 3.6 Save state and rewind

In: dot grid, head position, line counter, boundary tables, flash. The grid follows the port's
buffer, so the state is dominated by 128 KiB of flash. Rewind **on**: rescanning is frequent.

### 3.7 Acceptance

| test | fixture | asserts |
|---|---|---|
| round trip | our writer: 64 bytes → dots → the ported parser | the same 64 bytes |
| handshake | stub ticking `$0DFA0000`, waiting on `$0E00FFB1` bit 1, DMA3ing 40 bytes | eight lines in order, none lost |
| sizes | 1,872 / 2,912 / 1,344 / 2,112 | accepted; 2,000 refused |
| flash | write, power cycle, read | survives, calibration intact |

Fixtures are our own bytes; no Nintendo code, no card art. Pins: CRC32 of grid and flash.

### 3.8 Performance

A burst, not per frame. Method: a bench binary feeds a 2,912-byte dump 100 times on the
reference machine. Pass: under 200 ms per card, no frame overrun.

### 3.9 Licence census

| reference | what | licence, how verified | borrowable |
|---|---|---|---|
| mGBA | the e-Reader module and header, 1,661 lines | MPL-2.0 via API; file-level copyleft, so the port keeps the notice | **yes** |
| GBATEK | registers, formats, dot-code description | documentation | n/a |
| No\$gba | nothing — its e-Reader support is closed | closed source | no |

**Route: port the module, keep the notice, parse the containers from GBATEK** — the port gets
dot geometry and interleave right first time.

### 3.10 Slices

| id | work | after | own test |
|---|---|---|---|
| C1 | sensor registers, scanline DMA, flag | — | handshake test |
| C2 | dot grid, `.raw`/`.bin` parsing (port) | C1 | round-trip test |
| C3 | flash save, calibration, `scan_card`, menu row | C1 | flash test |
| C4 | 1200 DPI import (spike first) | C2 | 3 of 3 synthetic strips |

### 3.11 Open questions

- *Port or rewrite the geometry?* Port; MPL-2.0 fits our GPL-3.0-or-later.
- *Where does a card dump live?* Not in `saves/`; a scan is an input, remembered by folder.
- *Preview window?* No; front-end work, not the core.

## 4. 64DD (N64)

### 4.1 Verdict

- A drive and an IPL ROM: command state machine, mecha model, disk geometry. The H8 runs
  registers, not code of ours.
- 2.5k holds: 0.6 × 1,321 understates the image work, which no reference does for us.
- The hard parts are the **three image formats** and the **write-back policy**.
- v1 boots the IPL and runs ROM-area games.
- The IPL is a Nintendo ROM in three regional IDs; the refusal names it.

### 4.2 Detection

| input | test | outcome |
|---|---|---|
| IPL ROM | 4 MiB, bytes `$3B-$3E` = `NDDJ`, `NDDE` or `NDXJ` | **firmware**, region recorded |
| `.ndd` | exactly 0x3DEC800 = 64,931,840 bytes | LBA-ordered image |
| MAME image | exactly 0x435B0C0 = 70,627,520 bytes | physical-order image |
| `.d64` | system data at 0: region word `E848D316`, `2263EE56` or `00000000`, byte `$04` = `$10` | SDK master image |
| any of the three | region word at LBA 0 (retail) or LBA 2 (development) | confirms a disk |
| disk ID | LBA 14/15, or `$100` in a `.d64`; four ASCII bytes | title and status bar |
| `.eep` | 128 bytes beside the disk | the drive's EEPROM |

Two sizes are exact, so this is a three-way match, not a heuristic; the region word keeps a
`.d64` apart from a `.ndd`.

- `refused: 64DD disk needs the IPL ROM — set "Firmware" for this game in Main menu > Emulation`
- `refused: 64DD image is 0x400000 bytes — not a disk (0x3DEC800 ndd, 0x435B0C0 MAME, or a .d64 master)`

### 4.3 Hardware and reuse

| part | detail |
|---|---|
| buffers | C2 `$0500_0000-$0500_03FF`, sector `$0500_0400-$0500_04FF` |
| registers | ASIC `$0500_0500-$0500_057F`; sequencer RAM `$0500_0580-$0500_05BF` |
| IPL ROM | `$0600_0000-$063F_FFFF`, 4 MiB |
| geometry | 1,175 tracks per side, 2 blocks per track, 90 sectors (85 data), 232 down to 112 bytes by zone; 64.45 MB |
| disk types | 0-6 place the ROM/RAM boundary (type 0: ROM zones 0-2) |
| commands | NOP, read, write, seek, recalibrate, sleep, clear spindle, motor on/off, LED `$15`, version `$1B`, EEPROM `$1C`/`$1D`, memory address/byte `$30-$32`, development EXT1 |
| interrupts | mecha and block-transfer, cartridge line |
| IPL | `LeoDriveExist` wants `0x2129FFF8` at `$001010`; region `$09FF00` (`$C3` Japan, `$04` USA); font `$0A0000`; sound `$140000`; code `$8026_0000` |
| boot | disk ID to `$8000_01A0`, N blocks from LBA 24 to the entry point, jump |

Reuse: `crates/tendy-n64/src/pi.rs` — the PI DMA engine and BSD timing registers; the drive sits
in **PI dom2** (that file maps `$0500_0000-$05FF_FFFF` to it), so `DOM2_LAT/PWD/PGS/RLS` are
already the right shape, with DD timing.
`crates/tendy-n64/src/cart/mod.rs`: `Media::Disk64Dd` exists and produces "TendyEmu does not
read 64DD"; that refusal becomes the loader's entry point. `crates/tendy-n64/src/save.rs` for
the EEPROM. `Machine::disk_side` is the FDS shape, so the 64DD gets its own pair (§4.5). Port
target: `ares/n64/dd` (ISC, 1,321 lines) — registers, mecha, commands, RTC.

### 4.4 v1 scope

**In.** Three formats; three IPL regions; boot; reads and writes across the ROM/RAM boundary
with the ROM area protected; EEPROM; the host clock as RTC.

**Out.** Eject and insert while running: a mecha path of its own, and a disk change is a reset.
Writer commands `$18`/`$19`: calibration data no dumped disk contains. Multi-disk sets: the
disk-number field is shown, one image is open.

**Write-back.** ROM area never written: a write sets the protect error and leaves the image
byte-identical (a test hashes it). RAM area written in place, at state save, at exit, at most
once a second. A `.d64` without a RAM area is refused for writing, not padded. The drive's
write-protect flag is honoured, since the IPL sets it.

**Firmware.** IPL ROM. A Japanese IPL with a USA disk runs; the mismatch is reported.

### 4.5 Contract

Two provided-default `Machine` methods: `fn insert_disk(&mut self, image: Vec<u8>) ->
Result<DiskReport, DiskError>` and `fn disk(&self) -> Option<DiskInfo>` (title, id, format,
size, protected). Other cores inherit `DiskError::Unsupported`. `Capability::DiskImage = 32` gates the
menu row. `Media::Disk64Dd` keeps its
value and the parser stops refusing it. One firmware key, `dd_ipl`. Storage: `<disk>.eep`; the
disk is written in place. Detection: one rule after the cartridge rules — a disk must never reach
the ROM loader.

### 4.6 Save state and rewind

IPL out. In: ASIC registers, mecha state, command queue, RTC, EEPROM. The **disk is not in the
state**: it is external media. Dirty RAM blocks flush before a snapshot; restoring it onto
another image is refused by name. Rewind **off**: a per-frame flush of 38 MiB is not affordable.

### 4.7 Acceptance

| test | fixture | asserts |
|---|---|---|
| formats | one synthetic disk in all three containers | same LBA in all three; sizes exactly 0x3DEC800 and 0x435B0C0 |
| geometry | sweep of every zone boundary | offsets match the tables, no gap |
| boot | stub IPL setting the region, reading LBA 24, jumping | entry runs with `$8000_01A0` filled |
| protection | write to a ROM-area LBA | error set, image hash unchanged |
| persistence | write to a RAM-area LBA, reopen | bytes there; `.d64` without RAM refuses |

Pins: SHA-256 of the three images and of the ROM area after the protection test.

### 4.8 Performance

Memcpy plus zone arithmetic. Method: 1,000 random 4 KiB reads and 100 writes from a bench
binary, plus a 3,600-frame fixture with and without a disk. Pass: under 2% p99, under 5 ms per
1,000 reads.

### 4.9 Licence census

| reference | what | licence, how verified | borrowable |
|---|---|---|---|
| ares | the drive: registers, mecha, commands, RTC, 1,321 lines | ISC, file read; no per-file SPDX, one notice at the module root | **yes** |
| MAME | nothing — per-file licences need their own audit | per-file BSD-3 and GPL-2.0; not read | no |
| 64dd wiki | formats, system area, IPL facts | documentation | n/a |

**Route: port the drive; write the three formats from the wiki** — ares' loader takes a raw
`program.disk` and has no `.ndd`/`.d64` support.

### 4.10 Slices

| id | work | after | own test |
|---|---|---|---|
| D1 | geometry, LBA, three formats | — | format and geometry tests |
| D2 | ASIC registers, commands, mecha timing | D1 | command-trace test |
| D3 | IPL boot, PI dom2 media path | D2 | boot test |
| D4 | write-back, EEPROM, saves, state | D1, D3 | protection and persistence |

### 4.11 Open questions

- *Raise the 64 MiB archive cap to 72 MiB?* Yes: 67.4 MiB is legitimate, and Q13 in
  `DECISIONS.md` needs the amendment.
- *Run a disk with damaged system data?* Report and run; refusing locks out partial dumps.
- *`.d64` disk ID at `$100`?* Yes — the only reading consistent with the `$1E8` code.
- *EEPROM per disk or per drive?* Per drive, as the hardware has it.
