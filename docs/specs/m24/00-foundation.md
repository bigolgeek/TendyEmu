# 00. Foundation — the contract M24's nine additions share

Status: **draft for owner approval** (the SPEC amendment in §9 is the gate).
Depends on: nothing. Blocks: every slice in 01-06. Size: M, six slices (F1-F6 in `README.md`).

This file lands once. It fixes the ten `SystemKind` variants and their state tags, input,
pictures, storage and firmware, one detection order, and the two gates that change now that
code is ported rather than written from documents. Where 01-06 disagree, this file decides;
the report lists every edit.

## 1. Identity — ten variants, five new tags

| variant | tag | key | display name | legacy magic | crate |
|---|---|---|---|---|---|
| `Gb` | `"GB  "` | `gb` | Game Boy | `GBST` | `tendy-gb` |
| `Gba` | `"GBA "` | `gba` | Game Boy Advance | `GBAG` | `tendy-gba` |
| `Nes` | `"NES "` | `nes` | NES | `NESS` | `tendy-nes` |
| `Snes` | `"SNES"` | `snes` | Super NES | `SNST` | `tendy-snes` |
| `N64` | `"N64 "` | `n64` | Nintendo 64 | — | `tendy-n64` |
| `VirtualBoy` | `"VB  "` | `vb` | Virtual Boy | — | `tendy-vb` |
| `GameAndWatch` | `"GNW "` | `gnw` | Game & Watch | — | `tendy-gnw` |
| `PokemonMini` | `"PM  "` | `pm` | Pokemon Mini | — | `tendy-pm` |
| `Nds` | `"DS  "` | `ds` | Nintendo DS | — | `tendy-nds` |
| `Gc` | `"GC  "` | `gc` | GameCube | — | `tendy-gc` |

`SystemKind::ALL` grows from five to ten in this order: existing systems keep their menu
positions, new ones follow in build order, and the `"GC  "` doc comment that reserves that
tag is deleted. All five new variants return `None` from `legacy_state_magic()`; `from_tag`
walks `ALL`, so it grows for free, and `tag`, `key`, `display_name` and `legacy_state_magic`
are the only exhaustive matches. No tag collides with a legacy magic.

| add-on | host | detected as | firmware key | saves | state tag |
|---|---|---|---|---|---|
| Sufami Turbo | `Snes` | `Format::SufamiTurbo` | `sufami_turbo_base` per game | `<game>-a.srm`, `-b.srm` | `"SNES"` |
| Satellaview | `Snes` | `Format::Bsx` | `bsx_bios` per game | `<game>.bsm`, `<game>.srm` | `"SNES"` |
| e-Reader | `Gba` | `Format::Gba` (no new format) | none | `<game>.sav` 128 KiB | `"GBA "` |
| 64DD | `N64` | `Format::Disk64Dd` | `dd_ipl` per game | `<disk>.eep` 128 B | `"N64 "` |

An add-on never gets a `SystemKind`, a settings section or a folder: it lives in the host's,
and the boot cartridge or BIOS is excluded from its states.

## 2. The `Machine` contract

### 2.1 Capabilities

Values 0-26 are taken; nothing is renumbered. The mask widens from `u32` to `u64` because
27-32 need 33 bits and 0.3.0 leaves no headroom.

| value | capability | system | menu row |
|---:|---|---|---|
| 27 | `Stereo3d` | Virtual Boy | Stereo: anaglyph, side by side, one eye |
| 28 | `Touchscreen` | DS | touch hint, no row |
| 29 | `DualScreen` | DS | Screen layout: stacked, horizontal, top, bottom |
| 30 | `Microphone` | DS | Microphone level |
| 31 | `CardScan` | e-Reader | File > Insert card scan... |
| 32 | `DiskImage` | 64DD | File > Insert disk... |

`Capability` stays `#[repr(u8)]`; `has` and `with` shift a `u64`. Only `tendy-core` constructs
the mask, so the widening touches no core.

### 2.2 New provided methods

All eight have defaults, so the five shipping cores are untouched; the front end shows a row
only when the capability is present.

| method | default | core | notes |
|---|---|---|---|
| `set_stereo_mode(&mut self, Stereo)` | ignore | VB | `Stereo`: `Anaglyph`, `SideBySide`, `LeftEye`, `RightEye`; set at load and on change |
| `scan_card(&mut self, &[u8]) -> Result<ScanReport, ScanError>` | `Err(Unsupported)` | e-Reader | a decoded strip dump, never a camera frame |
| `insert_disk(&mut self, Vec<u8>) -> Result<DiskReport, DiskError>` | `Err(Unsupported)` | 64DD | whole disk image; replaces the inserted disk |
| `disk(&self) -> Option<DiskInfo>` | `None` | 64DD | title, id, container, size, protected |
| `set_touch(&mut self, Option<(u16, u16)>)` | ignore | DS | lower-panel pixels; `None` on release |
| `set_lid(&mut self, bool)` | ignore | DS | pauses the machine, raises the lid IRQ |
| `set_microphone(&mut self, u8)` | ignore | DS | 0-255, one sample per frame |
| `debug_text(&mut self) -> Option<String>` | `None` | DS | captured debug text, cleared on read |

`ScanReport` and `DiskInfo` carry the fields 01 §3.5 and §4.5 name; F1 fixes the Rust
spellings. `Stereo` lives in `tendy-core` so the app can set it through the trait.

### 2.3 Widened signatures

| item | today | after | why |
|---|---|---|---|
| `set_channel_mask` | `u8` | `u32` | DS has 16 channels |
| `Capabilities` | `u32` | `u64` | values 27-32 |
| `Buttons` | `ALL` 17, bits 0-16 | `ALL` 21, bits 17-20 | Virtual Boy's second D-pad |
| `SystemKind::ALL` | `[_; 5]` | `[_; 10]` | five new variants |
| `states.rs` version | Gb 10, Gba 14, Nes 13, Snes 15, N64 5 (`grep -rn "STATE_VERSION: u16" crates/`) | new variants 1 | first format is version 1 |
| `states.rs` filename | three schemes | new variants `{stem}-{slot}.state` | the common scheme |

`Buttons` is a public tuple field, so widening it is source-breaking; the workspace is the
only consumer. Every other method is reused unchanged, and deferred work is listed with its
slice: `set_disc` (S10), `Capability::GpuPicture` (macroquad 2D meets its budget), DSiWare
(S11) and any recompiler.

## 3. Input

| system | pad | stick / triggers | pointer | other |
|---|---|---|---|---|
| Virtual Boy | D-pad, A, B, Start, Select, `R_UP`-`R_RIGHT` | — | — | `set_channel_mask` mutes VSU channels |
| Game & Watch | A, B, LEFT, RIGHT, SELECT; lever in three zones | — | — | ACL maps to the app's reset |
| Pokemon Mini | A, B, C on `X`, power on `START`, shake on `L` | — | — | `tick_rtc` |
| DS | D-pad, A, B, X, Y, L, R, Start, Select | — | `set_touch`, lower panel | `set_lid`, `set_microphone` |
| GameCube | four pads: A, B, X, Y, Z, Start | stick, analog triggers, rumble, per player | — | trigger click at 90 % |

The app applies the deadzone once, before the core sees a value. Touch is in panel pixels,
mapped through the current DS layout by the app, and bindings stay per system.

## 4. Display

| system | `frame()` | picture | notes |
|---|---|---|---|
| Virtual Boy | 384×224 one eye or anaglyph; 768×224 side by side | `Picture::from_frame` | two native eye buffers; `frame_checksum()` hashes those, not the composed RGBA |
| Game & Watch | 640×480; 480×720 two panels | two constants | composed from LCD latch bytes |
| Pokemon Mini | 288×192 | one constant | 96×64 at 3×, integer scaling |
| DS | 256×384 | one constant | top rows 0-191, bottom 192-383; app composes four layouts |
| GameCube | 640×528 | one constant | EFB readback; PAL 640×576, app scales |

- `native_size` gains five rows; the DS row is the stacked picture, since layout is app
  composition. The Virtual Boy's three presentations share one eye height and change only
  the width, so the app treats that picture as dynamic, as it does for the N64.
- DS layouts: `stacked` 256×384 (default), `horizontal` 512×192, `top` 256×192, `bottom`
  256×192, each panel 4:3 with square pixels. Screenshots store the composed picture;
  `frame_checksum()` hashes the native buffer, so a presentation or layout change cannot move
  a pin.

## 5. Storage, firmware, saves

### 5.1 Firmware the user supplies

No Nintendo BIOS, IPL, MCU dump, key or game image ships. Two placement rules cover every case:

- **Media-adjacent images** are picked per game from **Main menu > Emulation > Firmware**:
  Sufami Turbo base cartridge, BS-X BIOS, 64DD IPL. Games and regions differ, so the row is
  per game.
- **Console-wide, optional images** live in **Settings > the system's section**: the GameCube
  IPL, the DS-mode optional firmware/BIOS images and the three DSi files each have a drawer row
  (Settings > DS for DS/DSi), or can be named in `[ds]` (`--ds-firmware`/`--ds-bios7`/`--ds-bios9`
  on the headless command line remember the DS-mode keys). None is needed to start a v1 game.

| system | user supplies | refusal when missing |
|---|---|---|
| Sufami Turbo | base cartridge dump | `refused: Sufami Turbo mini cartridge needs the base cartridge — set "Firmware" for this game in Main menu > Emulation` |
| Satellaview | BS-X BIOS | `refused: Satellaview data pack needs the BS-X BIOS — set "Firmware" for this game in Main menu > Emulation` |
| 64DD | IPL ROM | `refused: 64DD disk needs the IPL ROM — set "Firmware" for this game in Main menu > Emulation` |
| Game & Watch | the MCU dump is the game image | — |
| DSi mode (S11) | `bios7i.bin`, `bios9i.bin`, `nand.bin` under `ds/` or `[ds] bios7i`, `bios9i`, `nand` (Settings > DS rows) | `refused: DSi mode needs a DSi NAND image and BIOS files; add them in Settings > DS` |
| GameCube | nothing for v1; IPL only for the boot menu | `refused: the boot menu needs an IPL file that Nintendo owns; add your own in Settings > GameCube` |
| DS mode (optional) | `firmware.bin` (256 KiB), `bios7.bin` (16 KiB), `bios9.bin` (4 or 32 KiB) under `ds/`, or `[ds] firmware`, `bios7`, `bios9` | — ; each omitted piece keeps the generated firmware or HLE BIOS |
| Virtual Boy, Pokemon Mini | nothing | — |

The Game & Watch dump is a game image, not firmware: it opens through the ROM picker and is
never bundled. The six shipped binaries — FreeBIOS and the five PokeMini example ROMs, all
GPL-3.0-or-later — are in the asset census (§8.4).

### 5.2 Saves, states, rewind

| system | battery save | state (raw) | rewind |
|---|---|---|---|
| Virtual Boy | `.srm` 8 KiB | 339,008 B | on |
| Game & Watch | none | 96 B (SM5A), 120 B (SM510), 128 B (SM511) | on |
| Pokemon Mini | `.eep` 8,192 B | 5,432 B | on |
| DS | `.sav`, exactly the chip size | 5,328,000 B + save body | on; the load probe decides depth |
| GameCube | `.raw` card per slot | 53,522,432 B bare; 70,299,648 B with two 8 MiB cards, zstd before the container | off |
| Sufami Turbo | `-a.srm`, `-b.srm` | 256 KiB worst case + latch | on |
| Satellaview | `.bsm` 1 MiB + `.srm` 32 KiB | 1.03 MiB raw, tens of KiB compressed | on |
| e-Reader | `.sav` 128 KiB flash | ~128 KiB + dot grid | on |
| 64DD | `<disk>.eep` 128 B | ASIC, mecha, queue, RTC, EEPROM; the disk is excluded | off |

- The container stays version 2: four-byte tag, core version, CRC-32; every new core uses it.
- Rewind depth is probed at load, so the menu is right on the first open, and a core whose
  state exceeds the container cap reports rewind off instead of failing on first save.
- The 64DD state records the disk's path, container and a hash of the ROM area; restoring it
  onto another disk is refused by name. The GameCube's compressed state is checked against
  the 64 MiB cap before it is written.

### 5.3 Archive cap becomes per-extension

The 64 MiB cap is a bomb guard, not a media rule. Keep the hard `Read::take` shape and vary
the limit:

| extension | cap |
|---|---|
| `.nds`, `.srl` | 512 MiB |
| `.ndd`, `.d64` | 72 MiB |
| every other ROM type | 64 MiB |
| `.iso`, `.gcm`, `.rvz` | refused inside an archive; open the file directly |

This resolves 01 §4.11 without opening 72 MiB to every archive; `DECISIONS.md` Q13 becomes
"per-extension, as `00-foundation.md` §5.3 lists".

## 6. One detection order

| # | rule | test | result |
|---:|---|---|---|
| 1 | archive | unchanged; cap from §5.3 | inner file |
| 2 | NES family | unchanged | NES |
| 3 | GBA | unchanged logo window | GBA |
| 4 | Game Boy | unchanged logo window | GB |
| 5 | **DS** | `$15C` = `$CF56` and CRC-16/XMODEM over `$000-$15D` matches `$15E` | DS |
| 6 | N64 | three byte orders, unchanged | N64 |
| 7 | **Wii** | `$0018` = `5D 1C 9E A3` | **refused**, named as Wii |
| 8 | **GameCube** | `$001C` = `C2 33 9F 3D` | GameCube |
| 9 | **64DD** | 0x3DEC800 or 0x435B0C0 bytes; or a `.d64` region word at 0 | 64DD disk |
| 10 | **Pokemon Mini** | `MN` or `PM` at `$2100`, plausible reset entry, size above `$2100` | Pokemon Mini |
| 11 | **Sufami Turbo** | bytes 0-13 = `BANDAI SFC-ADX` | Super NES, mini cartridge |
| 12 | **Satellaview** | scoring SNES header with `$1A` = `$33` | Super NES, data pack |
| 13 | SNES | existing scoring, unchanged | Super NES |
| 14 | **Virtual Boy** | power-of-two size, 1 KiB-16 MiB, ASCII maker and game codes in the trailing header | Virtual Boy |
| 15 | extension fallback | §6.1 | system by extension |
| 16 | nothing matched | — | refusal |

The Virtual Boy row sits after the Super NES scorer because its evidence is structural and a
1 MiB Super NES ROM is also a power of two; a real Virtual Boy image cannot score as Super
NES. A `.vb` file that fails the probe still opens by
extension, with `Virtual Boy (header not recognised)`. The DS row sits after Game Boy and
before N64 because its logo is at `$0C0`, outside the GBA window. Game & Watch is
extension-only, since raw dumps have no header: `.gnw` with a size in {1,856, 2,048, 4,096}
opens, the CRC names the model, an unknown CRC opens the model picker.

### 6.1 Extensions

| extension | system | format | basis |
|---|---|---|---|
| `.vb`, `.vboy` | Virtual Boy | `Format::Vb` | signature, else extension |
| `.gnw` | Game & Watch | `Format::Gnw` | extension, size, CRC |
| `.min` | Pokemon Mini | `Format::PokemonMini` | signature, else extension |
| `.minc` | — | refused | colour-map augmentation |
| `.nds`, `.srl` | DS | `Format::Nds` | signature, else extension |
| `.app` | — | refused | DSiWare |
| `.iso`, `.gcm` | GameCube | `Format::GameCubeDisc` | signature, else extension |
| `.rvz` | GameCube | `Format::GameCubeDisc` | extension; its header decides the codec |
| `.wia`, `.ciso`, `.gcz` | — | refused | older containers, conversion hint |
| `.ndd`, `.d64` | 64DD | `Format::Disk64Dd` | size or region word |
| `.st` | Sufami Turbo save | save file | `SFC-ADX BACKUP` header; adopted |
| `.bsm` | Satellaview save | save file | memory pack; adopted |

Eight `Format` variants are new: `Vb`, `Gnw`, `PokemonMini`, `Nds`, `GameCubeDisc`,
`Disk64Dd`, `SufamiTurbo`, `Bsx`. The e-Reader adds none: its cartridge is a GBA cartridge and
a card scan is an input. `Refusal::gamecube_disc` is deleted; `Refusal::dd64` keeps its wording
and stops firing for a valid disk. `Detected` gains `gnw_model: Option<&'static str>`, and no
other field is needed.

## 7. Surfaces the app must grow

Every exhaustive match is in `crates/tendy-core/src/lib.rs` (variants, tags, `ALL`,
capabilities, methods), the three `tendy-detect` probes and the app's `loader.rs`, `menu.rs`,
`config.rs`, `paths.rs`, `display.rs`, `states.rs`, `audio.rs`, `rewind.rs`, `gamepad.rs`,
`headless.rs` and `draw.rs`. F6 walks them; no other file changes.

## 8. Provenance, ports and licence notices

Porting copyleft code is legal now, but the gate against unattributed borrowing must not
disappear: it changes from "no provenance" to **attributed provenance**.

### 8.1 The rule

1. A file under a **ported path** carries, in its first eight lines:

   ```text
   // Ported from <project> (<licence>), commit <40 hex>; upstream path <directory>.
   ```

   A ported file without the line fails the gate.
2. A **vendored tree** (`crates/tendy-gc/vendor/**`) carries one `README.md` at its root with
   the same five facts plus the tree's licence file, and its files keep their upstream
   headers, mixed ones included (the floating-point module carries a Dolphin copyright and a
   GPL-2.0-or-later notice, which stays).
3. Ported and vendored paths are **exempt** from the two behavioural-claim tests, since an
   honest port may cite the file it came from; every other tracked file keeps the old rule.
4. The private-material tests (drive paths, home paths, job and card ids) cover every tracked
   file, ported and vendored included.

### 8.2 The gate's shape

`tests/scrub.rs` keeps its four tests and gains `ported_files_carry_attribution` (every
`PORTED` prefix has the line, with a 40-hex commit and an SPDX licence) and
`vendored_trees_carry_a_notice`. `PROVENANCE_ALLOWED` gains no ported entry, because `PORTED`
replaces it. `EMULATORS` gains MAME, NooDS, melonDS, DeSmuME, VirtualFriend, rustual-boy,
PokeMini, Red Viper, Azahar and SkyEmu.

### 8.3 What is ported

| port | licence | what moves |
|---|---|---|
| VirtualFriend | MIT | V810, VIP, VSU (`tendy-vb`) |
| MAME SM5xx | BSD-3-Clause, per file | two 4-bit MCU cores (`tendy-gnw`) |
| PokeMini | GPL-3.0-or-later | S1C88, PRC, PWM (`tendy-pm`) |
| NooDS | GPL-3.0-or-later | ARM9/ARM7, 2D/3D, SPI, sound (`tendy-nds`) |
| gecko | GPL-3.0-only | core, wgpu backend, path crates (`tendy-gc/vendor`) |
| mGBA e-Reader | MPL-2.0 | dot-grid decode, card state (`tendy-gba`) |
| ares 64DD | ISC | drive, ASIC, mecha (`tendy-n64`) |
| SkyEmu table | MIT; the file carries melonDS's MIT notice | 6,779 rows of save data (`tendy-nds/data`) |

The MPL-2.0 e-Reader files stay MPL-2.0 file by file; the binary is GPL-3.0-or-later, and
MPL-2.0 §3.3 allows that. Each commit is filled when the port starts, and a blank commit
fails the gate, so no port can land unattributed. FreeBIOS is a shipped binary rather than a
port, so it is audited as an asset (§8.4).

### 8.4 Licence notices

`scripts/third-party-licenses.py` audits the linked crates and a `VENDORED` list against
GPL-3.0-or-later, and refuses to write `THIRD-PARTY-LICENSES.txt` on a missing licence. Three
changes:

1. `VENDORED` gains one row per ported or vendored tree (the eight in §8.3), each naming its
   licence file under `docs/third-party/`, so `gate_vendored` needs no new path.
2. A new `ASSETS` list covers binaries and data that are not Rust source (FreeBIOS, the five
   PokeMini example ROMs): name, licence, licence file, path, SHA-256. The render gains a
   "Third-party assets" section and the gate fails on a missing file, an incompatible licence
   or a hash mismatch.
3. `docs/licences.md` gains one row per project with the verification method: the upstream
   licence file plus a spot-check of the moving files' SPDX headers.

The GameCube tree also loses the unlicensed IPL stub it ships: `gc_custom_ipl.bin` and the
synthetic 2 MiB buffer around it are deleted at S2; direct boot does not need them.

## 9. SPEC amendment (owner gate)

Approving this folder amends `SPEC.md` in four places.

**§1, what TendyEmu is.** Replace the system list with: "One desktop application that plays
the five systems it ships today, plus Virtual Boy, Game & Watch, Pokemon Mini, Nintendo DS
and GameCube, and the Sufami Turbo, Satellaview, e-Reader and 64DD add-ons on their host
cores."

**§3, systems and file types.** Add these rows; the archive row keeps its meaning, with §5.3's
per-extension cap replacing the single 64 MiB figure.

| system | file types | notes |
|---|---|---|
| Virtual Boy | `.vb` `.vboy` | stereo presentation, no firmware |
| Game & Watch | `.gnw` | raw MCU dump, user supplied; sixteen models in v1 (six SM5A/SM510, ten SM511) |
| Pokemon Mini | `.min` | FreeBIOS ships; `.minc` refused |
| Nintendo DS | `.nds` `.srl` | DS mode; DSi is a later phase |
| GameCube | `.iso` `.gcm` `.rvz` | Wii refused by name; IPL optional |
| add-ons | — | Sufami Turbo and Satellaview on Super NES, e-Reader on GBA, 64DD on N64 |

**§4, detection.** Insert §6's order: DS between Game Boy and N64; Wii, GameCube and 64DD
after N64; Pokemon Mini, Sufami Turbo and Satellaview before the SNES scoring row; Virtual
Boy after it; Game & Watch in the extension fallback. The extension table gains §6.1's eleven
accepted extensions and five refusals, and the archive cap becomes per-extension.

**§10, out of scope.** Delete "New systems"; netplay, libretro, WASM, mobile, scripting,
localisation, SNES coprocessors and MSU-1 all stand. DSi, Wii and later consoles stay out. No
§6 amendment is needed: the 2026-12-11 row already sets GPL-3.0-or-later.

## 10. Open questions

- **Menu order:** append new systems in build order (recommended) or group handhelds first?
- **`Capabilities` width:** `u64` now (recommended, 33 bits needed) or two masks?
- **DS rewind:** on until S10 measures the depth (recommended), or off like the GameCube?
- **64DD archive cap:** per-extension 72 MiB (recommended) or raise the global cap?
