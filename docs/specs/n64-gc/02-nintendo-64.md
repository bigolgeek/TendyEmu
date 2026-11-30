# 02. Nintendo 64

**Status:** spec, v1 · **Depends on:** `01-foundation.md` · **Size:** L (S1–S10)
**Route:** D1 = A, D2 = HLE-first, D3 = software RDP.

A 64-bit MIPS CPU, a microcode-driven signal processor, a fixed-function rasterizer and 4–8 MiB of
RAM. The front end is hostile only in input, states and size; `01` settles those.

## 1. What the machine is

| part | what it is | v1 need |
|---|---|---|
| R4300i | 64-bit MIPS III at 93.75 MHz, 24 KiB L1, 32-bit bus | interpreter; recompiler if the spike misses |
| RSP | 62.5 MHz scalar + vector unit, 4 KiB IMEM, 4 KiB DMEM | HLE audio and graphics; LLE later |
| RDP | 62.5 MHz rasterizer: triangle/rectangle engines, 4 KiB TMEM, texture unit, combiner, blender | software rasterizer |
| RDRAM | 4 MiB, or 8 MiB with the Expansion Pak; a 9th bit per byte for coverage | both sizes |
| PI | cartridge and ROM DMA, two domains | cartridge reads |
| SI | joybus to four ports and their paks | four players |
| AI | 16-bit stereo DMA to the DAC; rate = VI clock ÷ (`DACRATE` + 1) | audio out |
| VI | framebuffer fetch, scaling, 60/50 Hz, interlace | one RGBA frame per video frame |
| MI / RI | interrupts; RDRAM refresh and timing | lines and timing only |
| PIF | 1,984-byte boot ROM plus 64 B PIF-RAM; runs the CIC handshake | HLE; no PIF image |
| CIC | 6101, 6102, 6103, 6105, 6106; boot checksum and region | 6101/6102 first, then 6103/6106, 6105 last |

Sources: n64brew, *Reality Coprocessor*, *RDRAM*, *Audio Interface*, *Video Interface*, *CIC*,
*Controller Pak*, *Joybus Protocol* (`https://n64brew.dev/wiki/…`).

## 2. Detection

### 2.1 Byte orders

Byte `$00` of the cartridge is a reserved constant — `0x80` in all known commercial ROMs — and is
not part of the PI BSD DOM1 configuration; bytes `$01`–`$03` carry that configuration: RLS/PGS in
`$01`, PWD in `$02`, LAT, the latency setting, in `$03`. Match the first three bytes; keep the fourth
for the status line, because replica cartridges may retune the latency and n64brew asks emulator
authors to load ROMs with arbitrary values in all four bytes.

| order | offset | full word | extension | conversion |
|---|---|---|---|---|
| native, big-endian | `$0000` | `80 37 12 40` | `.z64` | none |
| 16-bit swapped | `$0000` | `37 80 40 12` | `.v64` | swap each 16-bit pair |
| word reversed | `$0000` | `40 12 37 80` | `.n64` | reverse each 4-byte word |

- Minimum size `$1000` (4 KiB): a 64-byte header plus the 4,032-byte IPL3. Shorter is truncated.
- Other accepted extension: `.rom`, extension-only; a valid first word still opens it.
- Signature wins over extension; the existing conflict notice applies with the system names swapped.
- Normalise to big-endian **in memory at load**; keep the original bytes only for the CRC-32
  identity. The status line says `Nintendo 64 (byteswapped)` once.
- A 64DD disk (`.ndd`) is refused by extension and by failing the first-word check.

Sources: n64brew, *ROM Header* and *CIC*; YAGCD, *N64 cartridge header*; n64dev's header reference at
`http://n64.icequake.net/mirror/www.white-tower.demon.co.uk/n64/`.

### 2.2 Refusal wording

| case | text |
|---|---|
| no N64 word, no other system | `refused: not a recognised ROM (<file>)` |
| word matches, file under 4 KiB | `refused: <file> is cut short (N64 cartridge under 4 KiB)` |
| 64DD disk | `refused: <file> is a 64DD disk; TendyEmu does not read 64DD` |

## 3. Boot

The PIF talks to the CIC over joybus, verifies the cartridge's boot checksum, and releases the CPU. The cartridge's
own IPL3 (bytes `$0040`–`$0FFF`) initialises RDRAM, copies the game, and jumps to the entry point at
`$0008`. There is **no external BIOS to supply**: IPL3 is part of the user's dump.

1. **CIC behaviour is emulated, not read.** Seeds and checksums differ by part; v1 injects
   6101/6102, later slices add 6103/6106/6105. No PIF image is read or shipped. If a title ever
   needs the PIF ROM, the user supplies it through the existing `BootRom` capability (value 4).
2. **The first boot target is IPL3, not the game.** S2's test is reaching the header's entry point
   with RDRAM sized correctly — no retail image needed.

Sources: n64brew, *CIC* and *PIF*; YAGCD, *boot process*.

## 4. Cartridge, saves and media

**Size.** An N64 cartridge image can be exactly 64 MiB, the archive-entry cap in
`crates/tendy-detect/src/archive.rs`, so a 64 MiB ROM in a `.zip` fits and nothing larger does.
Direct files have no archive cap; D5 adds the guard only when GC is scheduled.

**Save types.** The header does not name the chip. A table keyed by cartridge ID, plus a per-game
settings override, defaults to EEPROM 4 Kbit when unknown.

| type | size | body |
|---|---|---|
| EEPROM 4 Kbit | 512 B | `.eep` |
| EEPROM 16 Kbit | 2,048 B | `.eep` |
| SRAM 256 Kbit | 32,768 B | `.srm` |
| FlashRAM 1 Mbit | 131,072 B | `.fla` |
| Controller Pak | 32,768 B (128 × 256-byte pages, 5 reserved) | `.mpk`, per player |

FlashRAM is command-driven; its command state is part of the save state. Sizes: n64brew,
*Controller Pak*; chip capacities from the same wiki's save-type pages, exercised by SaveTest-N64
(reference only).

**Pads.** Four ports. Each has a digital pad, A/B, four C buttons, L/R, Z, Start, an analog stick
and one accessory port. v1 emulates the Controller Pak and Rumble Pak; Transfer Pak and the Game Boy
Tower are refused by name (n64brew, *Joybus Protocol*).

## 5. v1 scope

**In:** R4300i interpreter with the MIPS III integer and FPU subset the boot path and suites use;
RSP HLE audio and fast3D graphics; software RDP (triangles, rectangles, textures and filtering,
combiner, blender, z-buffer, coverage and the 9th bit); RDRAM 4/8 MiB, PI, SI, AI, VI, MI, RI;
EEPROM/SRAM/FlashRAM saves; Controller Pak; Rumble Pak; four players; states tagged `"N64 "`.

| excluded | why |
|---|---|
| 64DD | a drive, its own IPL and a media format with no permissive test path |
| Transfer Pak, Game Boy Tower | needs a GB core behind joybus; a separate feature |
| RSP LLE | correct but slow to first light; the RSP boundary stays narrow for a later lane |
| ucodes beyond fast3D | each family adds a command stream; add as measured gaps |
| field-accurate 480i | v1 composites both fields into one 640×480 RGBA frame |
| VRU, Randnet keyboard | accessories with no software path in v1 |
| netplay, overclock, texture packs, cheats, TAS, debugger | features, each its own spec |

## 6. Save-state composition

| section | 4 MiB machine | 8 MiB machine |
|---|---|---|
| RDRAM | 4,194,304 | 8,388,608 |
| RSP IMEM + DMEM | 8,192 | 8,192 |
| RDP registers + TMEM | 4,608 | 4,608 |
| MI/PI/RI/SI/AI/VI registers | 256 | 256 |
| PIF RAM | 64 | 64 |
| CPU registers and coprocessor 0 | 1,024 | 1,024 |
| cart save (worst case) | 131,072 | 131,072 |
| **total** | **4,339,520** | **8,533,824** |

Tag `"N64 "`, container v2 (`01` §4), CRC-32 over the blob. The picture is stored by the rewind
ring, not in the state.

## 7. Audio and timing

- AI is 16-bit stereo. The rate is VI clock ÷ (`DACRATE` + 1); a `DACRATE` of 1103 gives 44,136 Hz
  on NTSC. Games also use 32 kHz-class rates. The core resamples to the app's 48 kHz;
  `sample_rate()` reports the app rate.
- AI DMA has a delayed-carry bug: when a transfer ends exactly on an 8 KiB page boundary, the next
  buffer address gains 0x2000. Reproduce it or audio drifts on affected titles (n64brew,
  *Audio Interface*).
- NTSC runs 60 frames a second and PAL 50; `frame_rate()` reads the country byte and the existing
  pacer uses it. `run_frame()` returns 1,562,500 CPU cycles at 60 Hz, 1,875,000 at 50, diagnostic
  only, fits `u32`.

## 8. Acceptance tests

### 8.1 Public suites

| suite | licence | proves | runs |
|---|---|---|---|
| n64-systemtest | MIT | CPU, exceptions, memory map, RCP behaviour, CIC boot | boots the suite; it tallies pass/fail on screen and in a memory word the harness reads |
| PeterLemon/N64 | Unlicense | bare-metal boot, VI, controller reads, RDP primitives | one ROM per demo; a frame pin after 600 frames |

Both are redistributable, fetched by the test-ROM script, never committed.

### 8.2 Synthetic images built in code

| test | proves |
|---|---|
| `detects_three_n64_byte_orders` | the three words normalise to one order |
| `refuses_a_short_cartridge` | the 4 KiB floor |
| `ipl3_reaches_the_header_entry_point` | boot from a 4 KiB synthetic cartridge |
| `state_round_trips_8mb_rdram` | v2 container, CRC, tag, 8,533,824-byte blob |
| `controller_pak_round_trips_32k` | pak persistence through the app path |

The synthetic cartridge is 4 KiB of header, IPL3 stub and NOP loop from literals in the test; no
Nintendo bytes.

### 8.3 Frame pins

FNV-1a 64 over the native buffer after 600 frames, one pin per public ROM and synthetic demo, in
`crates/tendy-n64/tests/pins.txt`. **Values do not exist yet**: S4 records them on first run, a
reviewer checks two runs agree, and any change is a picture change with its own issue.

What cannot be proved without retail software: commercial compatibility, ucode families no public
suite exercises, and licensed audio microcode. Those stay manual user tests, never slice criteria.

## 9. Performance

- CPU: **1.2 × 93.75 MHz = 112.5 M instructions/s**, measured by
  `cargo run --release -p tendy-spike-mips -- --seconds 10` on the reference machine in `01` §5.
  Separately, 600 frames of n64-systemtest in **≤ 8.3 s** wall clock (10 s at 1×).
- RDP: a 320×240 frame in **≤ 8 ms**, the half of a 16.6 ms frame left after the CPU; measured over
  600 frames by the S4 benchmark. This is a budget chosen here, not a measurement.
- Fail either: add the recompiler to S2, or re-baseline S3–S6. Do not tune the test.

## 10. Slices

| id | delivers | named test | size |
|---|---|---|---|
| S1 | detection, normalisation, refusals | `detects_three_n64_byte_orders` | S |
| S2 | R4300i interpreter, IPL3 boot, CIC 6101/6102 | `ipl3_reaches_the_header_entry_point` | L |
| S3 | memory map, PI DMA, cart reads, RDRAM sizing | `cart_rom_reads_through_pi_dma` | M |
| S4 | VI, framebuffer, clear and blit, pins | `vi_outputs_a_320x240_frame` | M |
| S5 | AI, RSP HLE audio, resampling | `ai_drains_44100hz_stereo` | M |
| S6 | RSP HLE graphics, software RDP | `rdp_triangle_matches_the_pin` | L |
| S7 | four pads, stick, paks | `controller_pak_round_trips_32k` | M |
| S8 | EEPROM, SRAM, FlashRAM | `eeprom_4k_round_trips` | M |
| S9 | states, container v2, rewind probe | `state_round_trips_8mb_rdram` | M |
| S10 | loader, menu, status bar, refusals | `n64_opens_from_the_menu` | S |

S2 and S6 move the estimate: a missed spike grows S2, a second ucode family grows S6.

## Open questions

- **Which audio ucode families in v1?** Recommended: the two most common, with a named gap list.
- **6105 boot in v1?** Recommended: no; a different checksum path and few titles.
- **Is a 4 KiB minimum safe for homebrew?** Recommended: yes; smaller cannot hold header plus IPL3.
- **Per-game save-type override?** Recommended: yes, one row; the header cannot tell us and a wrong
  guess loses saves.
