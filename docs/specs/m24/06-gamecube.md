# 06. GameCube

**Status:** spec, v2 · **Supersedes:** `docs/specs/n64-gc/03-gamecube.md` (2026-11-30, taken under D1 = A)
**Depends on:** `00-foundation.md` · **Size:** XL · **Gate:** S1 · **Wii:** refused by name, not built

## 0. Verdict

- **The licence objection is gone.** TendyEmu is `GPL-3.0-or-later` from the release after 0.3.0
  (2026-12-11), and Dolphin — the only complete GameCube core — is GPL-2.0-or-later. Nothing blocks
  a GameCube core on licence grounds any more.
- **The size objection stands.** Dolphin's GC-relevant engine is **355,361 lines of C++**, measured
  today (§1): 1.27× the 279,670 Rust lines in `app/` and `crates/` (280,916 with `tools/`, tests
  included). A Rust port at the survey's 0.6 ratio is ~213,000 lines — two to three years of
  slices, not a milestone.
- **Recommended route: vendor gecko** (GPL-3.0, Rust; 55,794-line core, a 7,819-line wgpu backend
  and 3,175 lines in four required path crates) as `crates/tendy-gc` behind our `Machine`. Dolphin's
  engine is the fallback behind the same boundary if the spike (§9) misses. A full Rust port and a
  clean-room core are priced and declined (§4).
- **v1 = one retail disc boots, renders the 640×528 EFB, plays at 60 fps at 1×, four pads, two
  memory cards, save states, rewind off.** §5 lists every exclusion with its reason.
- **No key material, no IPL, no Nintendo DSP ROM, no game image ships.** The IPL is optional, because a
  disc boots from its own DOL; a firmware-free path is the default. Dolphin's free DSP ROM
  replacement (§10) may ship for LLE; v1's HLE needs none.

### What changed from the 2026-11-30 file

| 2026-11-30 said | today | why |
|---|---|---|
| D1 = A: N64 only, GC out because every core is GPL | GC open; GPL-3.0-or-later app | owner decision 2026-12-11 |
| "No IPL, no core" | IPL optional; a disc boots from its DOL | the IPL draws the boot menu and animation, not the game |
| RVZ/WIA/CISO refused "because reading them means GPL code" | RVZ read in v1; WIA/CISO/GCZ refused with a conversion line | the GPL objection expired |
| "clean-room from YAGCD is the only route" | vendoring a GPL core is the route; clean-room is priced and declined | 213,000 Rust lines is not a plan |
| acceptance = loader tests plus a manual disc | adds synthetic DOL and GX tests, so CI proves a core runs code | §8 |

## 1. Size, re-measured

Measured 2026-12-11 on this machine, so no figure here is inherited. Method: sparse clone, then
`find … | xargs cat | wc -l` over `.c/.cc/.cpp/.h/.hpp`, blank lines and comments included (the
survey's basis).

| what | files | lines | commit |
|---|---|---|---|
| Dolphin `Source/Core` including `DolphinQt` | 2,058 | 475,887 | `5565b413` |
| Dolphin `Source/Core` minus `DolphinQt` | 1,646 | **408,252** | `5565b413` |
| Wii-only areas (`Core/IOS`, the Wiimote directories) | 153 | **52,891** | `5565b413` |
| **GC-relevant remainder** | 1,493 | **355,361** | `5565b413` |
| PowerPC, all (interpreter 6,037; x86-64 JIT family 15,143; AArch64 JIT 12,593) | 116 | 46,795 | `5565b413` |
| VideoCommon (TEV, textures, shader generators) | 244 | 61,277 | `5565b413` |
| VideoBackends (Software 6,734; Vulkan 10,002; D3D12 5,324; OpenGL 5,749; Metal 972) | 177 | 34,071 | `5565b413` |
| Core/HW (DSP HLE 7,759; DSP LLE 573; EXI 8,734; SI 3,598; DVD 5,364; memory card 3,590) | 250 | 59,659 | `5565b413` |
| DiscIO (raw, RVZ/WIA, CISO, GCZ, TGC, FST) | 67 | 17,611 | `5565b413` |
| gecko core crate | 205 | **55,794** | `7064036` |
| gecko wgpu backend | 14 | 7,819 | `7064036` |
| gecko path crates (`image`, `dff`, `disasm`, `memfs`) | 16 | 3,175 | `7064036` |
| TendyEmu `app/` + `crates/` `.rs`, tests included | 607 | **279,670** | `952986b` |
| TendyEmu `tools/` `.rs` | 8 | 1,246 | `952986b` |
| survey figures §3.13 | — | 408,246 / 52,693 / ~355,000 / ~210,000 estimate | earlier |

Three findings that matter:

1. The survey reproduced to **0.002 %** (408,252 vs 408,246), so its sizing method was sound.
2. The port price tag is 0.6 × 355,361 = **213,217 Rust lines**, plus the app work; that number
   decides §4.
3. The GameCube core is **not one system's worth of code**: the CPU is 13 % of it, graphics 27 %,
   disc and I/O 22 %. A slice list that starts with the CPU and reaches the GPU two years later is
   backwards; §11 starts with the spike.

## 2. Detection

The probe already exists: `crates/tendy-detect/src/signature.rs` reads the four magic bytes at
`$001C` today and returns `SigRefusal::GameCubeDisc` ("GameCube is not supported"). The work is to
turn that refusal into a match and add the extension row — not to write detection from nothing.

| check | offset | value | result |
|---|---|---|---|
| GameCube magic | `$001C` | `C2 33 9F 3D` | GameCube disc |
| Wii magic | `$0018` | `5D 1C 9E A3` | **refused**, named as Wii |
| disc ID | `$0000` | 6 bytes: ID, two game-code bytes, region letter, two maker bytes | identity in the status bar |
| region letter | `$0003` | one byte: `E` USA, `J` Japan, `P` Europe, `D/F/I/S` European languages, `K` Korea, `R` Russia | 60/50 Hz default |
| DOL offset | `$0420` | big-endian file offset | the executable to run |
| file table offset | `$0424` | big-endian file offset | root directory |
| file table size | `$0428` | bytes | directory walk |
| file table capacity | `$042C` | bytes | sanity check only |

Sources: YAGCD chapter 13 ("DVD Structure") gives the `$0420`/`$0424`/`$0428` offsets and the
1,459,978,240-byte capacity; WiiBrew, "Wii disc", gives the two magic words, the region letters and
the 2,048-byte sector. Both pages are documents; their facts are paraphrased, not quoted. Both
magic words are zero on the other medium, so the two rows cannot collide.

| extension | format | rule |
|---|---|---|
| `.iso`, `.gcm` | raw disc | the normal input; a trimmed image is accepted |
| `.rvz` | Dolphin container | accepted in v1 through gecko's `image` crate (RVZ module, zstd); block size, codec and partition table come from its own header |
| `.wia`, `.ciso`, `.gcz` | older containers | refused by name with a one-line conversion hint |
| anything else with the GC magic | raw disc | the signature wins (SPEC §4 step 4) |

Validation, all before a core is built:

- the file must hold the **header through `$0440`** and the DOL it names: `$0420` plus at least one
  section, all inside the file;
- the file table at `$0424`, of `$0428` bytes, must be inside the file; one that does not fit is a
  **truncated image**, refused;
- a disc inside a `.zip` or `.7z` is unpacked once, then opened like any disc (below). The 64 MiB
  entry cap (D5, unchanged) is for cartridges, which are still read into memory.

### A disc inside an archive (#276)

- **Which member.** The archive's directory names it; nothing is decompressed to find it. The first
  `.iso`, `.gcm` or `.rvz` in stored order, unless the archive also holds a file named for another
  system, which wins as before. A two-disc archive opens its first disc.
- **Before writing.** The single-file guard applies to the member's size. Its first 128 bytes must
  carry the GameCube magic (raw or RVZ); a Wii disc gets the Wii line.
- **Unpacking.** Streamed to `<data root>/cache/discs/`, on a worker thread, into a `.part` file
  renamed only when the length and the archive's checksum are right. Any error or cancel removes it.
  A `.7z` is decoded on one thread: more would hold the disc in memory and slow the cancel.
  The `.part` name carries the process id, so two windows never write to one file. One left by a
  killed or crashed run is removed by a later unpack, once it has not been written for a day (by
  the file's own time: Windows' folder listing is stale while a file is open).
  The window shows `Unpacking <archive>... NN%`; Esc cancels. At 100% the disc is being checked and
  flushed to the drive, and the flush cannot be cut short: Esc leaves the screen at once, and the next
  open waits for the worker to end. The whole disc is then kept, unless Esc came before the checksum
  read, which discards it. A second open replaces the running
  unpack (the last thing asked for appears); the same archive again keeps it running.
- **Cache file.** Named from the CRC-32 of the archive's path, its size and its modified time, never
  from the member's name. A later open with all three unchanged opens it at once.
- **Saves, states, the recent list** follow the archive's path, not the cache file.
- **Clearing.** Setup ▸ Folders shows `Unpacked discs: N GB` with `Clear unpacked discs` (asked twice). It
  removes files in `cache/discs/` only, and keeps the one being played.
- Only the window unpacks. `--headless` refuses an archived disc.

Refusal wording, exact:

| case | line |
|---|---|
| Wii disc | `refused: <file> is a Wii disc; TendyEmu does not play Wii` |
| truncated disc | `refused: <file> is a GameCube disc cut short (header or file table past the end)` |
| legacy container | `refused: <file> is a .<ext> image; convert it to .rvz or .iso first` |
| archived disc without the GameCube magic | `refused: <member> is not a GameCube disc image` |
| archived disc, `--headless` | `refused: <archive> holds a disc image, which only the window unpacks; open it there` |
| no room to unpack | `refused: not enough free disk space to unpack <archive>` |
| the cache cannot be written | `refused: cannot write the disc unpacked from <archive>: <reason>` |
| damaged member | `refused: cannot unpack <archive>: <reason>` |
| over the single-file guard (S3 adds it) | `refused: <file> is <n> GB, over the 1.5 GB single-file limit` |
| IPL asked for, absent | `refused: the boot menu needs an IPL file that Nintendo owns; add your own in Settings ▸ GameCube` |

The 1.5 GB guard is new in S3: a disc is 1.36 GB.

Only the last row can hit a working disc, and only when the boot menu was asked for.

Code impact: one `Format` variant, one `SystemKind` arm, twelve tests.

## 3. Hardware inventory, and what is reused

| part | documented spec | what a core must do |
|---|---|---|
| Gekko | PowerPC 750CXe derivative, 486 MHz (Nintendo's sheet says 485 MHz), 32 KiB L1I + 32 KiB L1D, 256 KiB L2, paired-single FPU | execute ~486 M instructions/s; a recompiler, not an interpreter |
| Flipper | 162 MHz; TEV combiner with a 4-bit stage index (16 stages); 640×528 maximum EFB; 2 MiB embedded 1T-SRAM for colour and 24-bit Z; 1 MiB texture memory | a TEV pipeline, EFB and texture-cache model, not a normal framebuffer |
| MEM1 | 24 MiB 1T-SRAM at `$8000_0000` cached, `$C000_0000` uncached (physical 0) | ordinary RAM, 32-byte cache lines |
| MEM2 | 16 MiB DRAM at `$9000_0000` cached, `$D000_0000` uncached (physical `$1000_0000`) | second bank, slower, used for textures and FIFO |
| ARAM | 16 MiB, 8-bit bus, **no CPU address**: reached only through the DSP's ARAM DMA (YAGCD ch. 4 lists none) | a separate DMA-driven space |
| DSP | 81 MHz, 16-bit, 8 KiB instruction RAM + 8 KiB instruction ROM, 8 KiB data RAM + 4 KiB data ROM | HLE the game's microcode; Nintendo's ROMs never ship, and Dolphin's free replacement (§10) covers LLE |
| DVD | CAV drive, 1,459,978,240 bytes per disc, ~128 ms average access | async reads with a timing model |
| memory card | 512 KiB, 2 MiB or 8 MiB; 8 KiB blocks; the first five blocks are the system area | a card image per slot, formatted on first use |
| controllers | four ports; stick, analog L and R with a digital click, rumble | four pads through the existing input contract |
| video out | NTSC 640×480 at 59.94 Hz; PAL 640×576 at 50 Hz (VI vertical scaling from the 640×528 EFB) | one progressive frame per field pair in v1 |

Sources: Nintendo's *GameCube Architecture Guide* (2001) and YAGCD (hitmen.c02.at, 2006) for the
floor plan; the EFB maximum and the 4-bit TEV stage index were re-read from Dolphin's own video
headers today, so they are implementation-checked as well as documented.

**One gap in the buy option:** gecko's GC path allocates no MEM2 (`mem2_len = 0` for non-Wii), so
the 16 MiB texture/FIFO bank is missing; S1's five-title bar tests exactly that.

### What TendyEmu already has that this uses

| need | existing code | how |
|---|---|---|
| contract, input, state tag | `crates/tendy-core/src/lib.rs` | `Machine` and `Stick` unchanged; `Buttons` and `Capabilities` widen as `00-foundation.md` §2.3 fixes |
| state container | `crates/tendy-core/src/state.rs` | v2 header, tag `"GC  "` |
| magic probe and refusals | `crates/tendy-detect/src/signature.rs`, `extension.rs`, `lib.rs` | the GC row already exists as a refusal |
| load, menu, folders | `app/tendyemu/src/loader.rs`, `menu.rs`, `paths.rs` (folders), `first_run.rs` (old-app import) | one arm and one bit each; `ensure_layout` already walks `SystemKind::ALL` |
| picture | `app/tendyemu/src/display.rs` | a `Picture::GAMECUBE` 640×528 constant (the EFB) |
| audio out | `app/tendyemu/src/audio.rs` | 48 kHz, stereo `f32`; the rate setting and `set_sample_rate` already exist |
| four pads, stick, triggers, rumble | `app/tendyemu/src/gamepad.rs` | already XInput slots 0-3 |
| state slots | `app/tendyemu/src/states.rs` | `slot_count`, `state_path` |
| headless sweep | `app/tendyemu/src/headless.rs` | loops over `SystemKind::ALL` |
| VI timing pattern | `crates/tendy-n64/src/vi.rs` | a reference for how a VI device is shaped, not shared code |

**Nothing from `tendy-n64`'s CPU, RSP or RDP is reused.** Different architecture, different bus,
different graphics model. The N64 work bought the app-side furniture (four pads, memory-card
methods, state tags), and that is the whole overlap.

## 4. Routes priced

Four legal routes. Prices are in TendyEmu slices (1-2 weeks each), not calendar optimism.

| route | what is bought | what it costs | first frame | verdict |
|---|---|---|---|---|
| **A. Vendor the Dolphin engine** as a C++ static library behind a small C ABI | 355,361 lines of the most compatible GC core in existence; x86-64 and AArch64 JITs; software, Vulkan, D3D12, OpenGL and Metal backends; DSP HLE and LLE; RVZ/WIA/CISO; memory cards; mature save states | CMake plus MSVC/clang on three OSes in CI; a C++ toolchain nobody else in the repo needs; a global `System`, three internal threads and a present loop to bend behind a per-instance C ABI; state blobs pinned to the Dolphin version that wrote them; +40-60 MB binary; 355k lines the fleet can read but not patch | 4-8 weeks | **fallback**, and the benchmark for compatibility |
| **B. Vendor gecko** (Rust, GPL-3.0): its core crate, wgpu backend and four path crates, stripped of frontends | 55,794 lines of core Rust with the same shape as our workspace, plus a 7,819-line wgpu backend and 3,175 lines of path crates; its own JIT for PowerPC, DSP and vertex decode; `System`, `InputSink`, `AudioSink`, `RenderSink` traits already host-facing; its own save states | GPL-3.0 with no "or later" grant (the combined binary is GPLv3 either way — see §10); one maintainer, compat below Dolphin's, and no MEM2 in its GC address space (§3); a forked wgpu pinned to a git branch that must be pinned to a commit and vendored; **no software renderer**, so frames come back by GPU readback or a shared texture; a 4,664-byte IPL stub we cannot ship (§10) | 3-5 weeks | **recommended** |
| **C. Port Dolphin to Rust**, file by file | our own core, our state layout, one language, one build | 213,217 lines at the survey ratio; ~18-30 months of slices; every Dolphin bug becomes ours to find | 12+ months | declined |
| **D. Clean-room from YAGCD** | no borrowed code at all | 200,000+ lines with no compatibility oracle; a homebrew-only core for years | 12+ months | declined; only sane for a homebrew-only core |

**Why B over A.** Both reach a retail disc; only one of them keeps `cargo build` as the whole build.
The fleet lives in Rust: it can read, test and patch gecko's 67k lines, and cannot do that with
355k lines of C++ that arrive with their own allocator, threading and build system. B is also
reversible: the adapter is one crate, so a Dolphin-backed `Machine` can be swapped in behind it if
gecko's compatibility disappoints.

**Why not A as the primary.** A is the better emulator and the worse TendyEmu: every future agent
touching GameCube would need a C++ toolchain, a CMake configure and Dolphin's global state machine.
It is the right fallback because it is the one route that drops in without touching the contract.

**Why not C or D.** At 213,000 lines, C is the whole fleet for two years and has no compatibility
target at the end of year one; D is worse, a core with no oracle cannot be told from a buggy one.

**What B must strip before it lands** (this is the cut list, and it is not optional):

| in the gecko tree | action | why |
|---|---|---|
| `crates/gecko/src/ipl.rs` includes a **4,664-byte** custom IPL stub (`gc_custom_ipl.bin`) from an unlicensed repository; the 2 MiB is a synthetic ROM buffer built around it and two Apache-2.0 fonts | **delete the stub**; boot from the disc's DOL; keep the fonts with their notice | the source repository has no licence file, so the stub is all rights reserved (§10) |
| Dolphin boot-menu fonts included from a Dolphin data directory | keep, with the Apache-2.0 notice | Droid Sans derivatives, verified (§10) |
| Wii paths (`hollywood`, Starlet LLE, USB, the default-on `wiimmfi` feature) | leave compiled but unreachable; turn `wiimmfi` off | not feature-gated upstream; Wii is refused before a core exists, so gating is an optional size trim |
| 15 frontend/debug/tool crates (`app`, `debugger`, `fifoplayer`, `mcp`, `scripting`, …) | do not vendor | not part of the core |
| `image`, `dff`, `disasm`, `memfs` | **vendor** with the core | required path crates: RVZ/ISO reader, texture constants, disassembler, in-memory FS |
| the forked wgpu git dependency | vendor at a pinned commit, or carry the patch set | a branch is not reproducible |

The boundary is `crates/tendy-gc`: a `GcMachine` that owns the vendored core and implements
`Machine`. Nothing in `app/` may name the core crate's types.

## 5. v1 scope

**In:**

- Gekko, interpreted and JIT, from the vendored core.
- Flipper GX and TEV through the core's wgpu backend, rendered **offscreen at 1×** and read back as
  RGBA into `Machine::frame` (the bridge that keeps the app on macroquad for now). The window is
  drawn with OpenGL, so there the core uses Vulkan, DirectX 12 or Metal only: starting wgpu's GL
  backend takes the window's context away (`leave_gl_to_the_window`). Headless runs keep every
  backend.
- MEM1, ARAM, EFB, texture memory; MEM2 only if S1 shows titles need the bank (§3).
- DSP HLE (the game's microcode) at 48 kHz; no DSP ROM required.
- Disc boot **without an IPL**: header, DOL, file table, then the game's own entry point.
- Raw `.iso`/`.gcm` and `.rvz`; the disc's file table exposed through `cart_identity`.
- Two memory-card slots (`.raw` images, 512 KiB/2 MiB/8 MiB, formatted on first use).
- Four pads: stick, analog L/R, digital click, rumble; keyboard for player 1.
- Save states in the core's own container inside the app's v2 container, tag `"GC  "`; rewind off.
- A 640×528 picture (the EFB; NTSC's 480 active lines sit inside it), `Aspect::Four3` by default.

| excluded | why |
|---|---|
| Wii | different hardware and ten times the platform work; refused by magic, before a core exists |
| `.wia`, `.ciso`, `.gcz` | legacy containers with no users left; a conversion line costs one sentence, a reader costs a slice |
| broadband adapter, modem adapter | no local test path and no local-play story |
| Game Boy Player | needs a GBA core on the joybus; its own add-on spec (survey §3.6), and it cannot ship before GC |
| multi-disc titles | needs a new contract method to swap the disc file; one slice, listed as S10's tail |
| netplay, texture packs, cheat engine, TAS, debugger rows | features of their own, each a later spec; the core has hooks for some, v1 wires none |
| field-accurate 480i and PAL 576i | v1 presents one progressive frame per field pair; interlace is a display option, not a core change |
| widescreen hacks, custom textures, free look, frame dumping | Dolphin features, not emulation requirements |

Firmware the user must supply: **none for v1**. The IPL only opens the boot menu; the DSP ROMs
matter only for a later LLE slice, and Dolphin's free replacement (§10) covers that without a
user dump. The IPL is refused with §2's wording when absent; nothing Nintendo's is bundled or
downloaded.

## 6. Contract needs

Every change this system forces, by site.

| # | site | change | why |
|---|---|---|---|
| 1 | `crates/tendy-core/src/lib.rs` `SystemKind` | add `Gc`; `ALL` becomes ten; `tag` `"GC  "`; `key` `"gc"`; `display_name` `"GameCube"`; `legacy_state_magic` `None` | identity, folders, settings |
| 2 | `Capability` | **no new variants** — `AnalogStick`, `FourPlayers`, `Rumble`, `MemoryCard` already exist | GC's whole interface is covered |
| 3 | `Buttons` | **no new bits** — A, B, X, Y, START, Z and the D-pad are enough; `L`/`R` stay the digital click | the analog travel is `set_triggers`, not a bit |
| 4 | input methods | `set_stick`, `set_triggers`, `set_buttons_for`, `set_rumble` — all already provided defaults | four pads with no trait growth |
| 5 | storage methods | `memory_card(slot)`, `load_memory_card(slot, bytes)` — already provided | the app owns the files; cores get bytes |
| 6 | `frame()` | 640×528 RGBA, 1,351,680 bytes | the EFB is one size; the largest picture in the app today is 320×240 |
| 7 | `app/tendyemu/src/display.rs` | `Picture::GAMECUBE`, one `native_size` arm, `Aspect::Four3` default | fitting and window scale |
| 8 | `run_frame` | returns 8,100,000 cycles at 60 Hz (486 MHz ÷ 60); `frame_rate` 59.94 / 50 | the pacer and the status line |
| 9 | `set_sample_rate` / `drain_audio` | native 48,000 Hz; interleaved stereo `f32`; resample if the device opened at another rate | `set_sample_rate` already asks each core; GC's native rate is the mixer default |
| 10 | `channel_names` | `&[]` in v1 — the HLE mixer has no stable channel names | no per-channel mute row yet |
| 11 | `save_state` / `load_state` | the core's own zstd-compressed blob inside the v2 container | state tag, CRC, 64 MiB guard |
| 12 | `state_refusal` | refuses over 64 MiB before allocating | checked on the compressed blob, the only form the app sees (§7) |
| 13 | `cart_identity` | disc ID (6 ASCII bytes) + CRC-32 of the file | recents, status bar, per-game settings |
| 14 | `cart_storage` | `"Disc + two cards"` / `"Disc, no card"` | one status line |
| 15 | `crates/tendy-detect/src/lib.rs` | `Format::GameCubeDisc`; delete the `gamecube_disc` refusal helper, keep `wii_disc` | the disc is now a system, not a dead end |
| 16 | `app/tendyemu/src/menu.rs` | one bit in the `Systems` mask | drawer rows per system |
| 17 | `app/tendyemu/src/states.rs` | `Gc` joins the `Snes \| N64` slot arm | five slots, same naming |
| 18 | `app/tendyemu/src/loader.rs` | a `Gc` arm that builds `GcMachine` | the one place a core is constructed |
| 19 | `app/tendyemu/src/audio.rs` | no new rate class: keep the 48 kHz default | `set_sample_rate` and the rate setting already exist |
| 20 | `app/tendyemu/src/paths.rs` (`ensure_layout`) | the `gc` folder appears automatically; card files are created on first write | `ensure_layout` already walks `SystemKind::ALL` |
| 21 | `Machine::set_disc` | a new provided method `set_disc(index: u8, bytes: Vec<u8>) -> Result<bool, String>`; the default refuses by name, `tendy-gc` puts the image in the drive and keeps the console running | a multi-disc title's second disc (S10) |

Input mapping (player n, `0..=3`):

| GameCube | contract |
|---|---|
| stick | `set_stick(n, Stick { x, y })`, −32768..=32767, app deadzone applied once |
| A, B, X, Y, Start, Z | `set_buttons_for(n, …)` |
| D-pad | the same `Buttons` bits as every other system |
| L / R analog travel | `set_triggers(n, left: u8, right: u8)`, 0..=255 |
| L / R digital click | the `L`/`R` bits, set when the host trigger passes ~90 % |
| rumble | `set_rumble(n, on)` |

**Threading.** The vendored core may run worker threads internally (its render sink and audio sink
are `Send`). The adapter owns them: `run_frame` returns one finished picture, all worker threads are
joined before the core is dropped, and no `Machine` method requires `&mut self` across a thread
boundary. The app keeps one frame thread.

**Deferred contract additions**, named now so they are not discovered late:

| addition | needed for | when |
|---|---|---|
| `Capability::GpuPicture` + a present handle | a shared-texture path instead of readback | after the app moves to wgpu (S8 tail) |

## 7. Save states and rewind

| section | bytes |
|---|---|
| MEM1 | 25,165,824 |
| MEM2 | 0 — the GC path never allocates it |
| EFB (the 2 MiB embedded memory) | 2,097,152 |
| MMIO register window (the core keeps all 8 MiB) | 8,388,608 |
| texture memory | 1,048,576 |
| DSP: IRAM 8 KiB + IROM 8 KiB + DRAM 8 KiB + coefficients 4 KiB + 16 MiB ARAM | 16,805,888 (3 × 8,192 + 4,096 + 16,777,216) |
| locked cache (16 KiB) | 16,384 |
| two card images | 512 KiB-8 MiB each |
| **raw payload, no cards** | **53,522,432 B (51.0 MiB)** |
| **raw payload, two 8 MiB cards** | **70,299,648 B (67.0 MiB)** |

The composition follows the core's serializer (`savestate.rs`), not a hardware floor plan: RAM, EFB,
the 8 MiB register window, texture memory, DSP memory with ARAM, the 16 KiB locked cache and the
card images. MEM2 is absent because the GC path never allocates it (§3), so a title that uses
`$9000_0000` cannot round-trip through a state either.

The core compresses the payload with zstd level 1 before `Machine::save_state` returns it, so the
**64 MiB** cap is checked on compressed bytes. S10 measured it on five retail discs with the app's
two 512 KiB cards attached: **54,598,661-54,598,703 B raw** and **70 KB-2.07 MB compressed**
(0.1-3.8 % of raw, the low end on a screen whose memory is still mostly empty). Every one is a
pre-gameplay state (§9), and a title that defeats the cap still gets a per-system limit, not a
truncation.

**The cards are the app's files, not the state.** The core's serializer carries each card's flash,
because it serializes the EXI device; the adapter does not rely on that copy. `load_state` puts the
live card images back after the core has loaded, so a state never rolls a card back to the moment it
was taken and never rewrites the `.raw` the app owns (S5, S10). The cost is honest and bounded: a
state taken with a card inserted carries that card's bytes, and a state whose card has since changed
size is refused by the core with its topology line rather than silently swapping a card underneath
the game.

**Rewind: off.** A 128 MiB ring holds one 51-67 MiB raw snapshot; zstd at level 1 buys a handful,
still under a second, far below the three-second floor in `00-foundation.md` §4.4. The row stays
hidden, as the N64 spec ruled.

## 8. Acceptance tests

No test needs a copyrighted ROM. Every synthetic input below is built in code, byte by byte, and
committed as a builder, not as a file; deviation, item 7: no public GameCube test ROM exists,
so there is nothing to name.

| test | proves | needs |
|---|---|---|
| `detects_the_gamecube_magic` | a 0x440-byte header with `C2339F3D` at `$001C` detects as `Gc` | nothing |
| `refuses_the_wii_magic` | the Wii word at `$0018` is refused by name, not opened | nothing |
| `refuses_a_truncated_disc` | a DOL or file table past the file end is refused with the §2 line | a synthetic header |
| `a_disc_in_an_archive_unpacks_once_and_then_opens_at_once` | a GC disc inside a `.zip` and a `.7z` is unpacked, plays, and is reused (`app/tendyemu/tests/unpack.rs` holds the failure cases) | synthetic archives |
| `boots_a_synthetic_dol` | header, file table, DOL load and the first 64 instructions of hand-assembled PowerPC run and leave a known value in `r3` | a synthetic image |
| `tev_draws_a_known_pixel` | a hand-built GX display list clears to a known colour and draws one quad; the 4×4 patch checksum matches | a synthetic image |
| `ai_produces_48k` | a synthetic audio DMA drains 48,000 stereo frames per second of emulated time | a synthetic image |
| `memory_card_round_trips` | a blank 512 KiB card formats, takes a save, reloads and returns the same bytes | nothing |
| `two_cards_are_independent` | slot A and slot B hold different images | nothing |
| `four_pads_report_independently` | each of the four ports sees only its own input | nothing |
| `state_size_is_measured` | a running core reports raw and compressed sizes; the compressed blob is under 64 MiB | a built core |
| `over_64_mib_is_refused` | a doctored container is refused without allocating | nothing |
| `swap_disc` | a second disc goes into the drive and the console keeps running — same PC, same cycle, same frame — and the drive serves the new disc's header; a foreign image is refused | two synthetic images |

The synthetic disc builder is the important one: a 0x440-byte header, one 0xC-byte file-table entry
pointing at itself, and a 0x140-byte DOL whose text section is a dozen PowerPC instructions
(`li r3, 0x1234; b .`). It proves boot, file table, DOL parsing and the CPU with zero borrowed bytes.
The GX test proves the display-list and readback path — not commercial accuracy, which only the
user's own disc can prove.

**Manual tests, user's own disc, results never committed:** boot to the first frame; audio matches
the user's console; a card save survives a power cycle; a frame checksum recorded in the user's own
settings folder. A frame checksum derived from a copyrighted disc is not committed even without the
pixels — same rule the N64 spec uses.

**Pins:** the state tag `"GC  "`, the synthetic-DOL register value, the GX patch checksum, the four
refusal strings, and the 64 MiB guard. Each is a constant in a test; a change to any is a deliberate
edit.

## 9. Performance

Reference machine: AMD Ryzen 7 5800X3D, 32 GiB, Windows 11, release build — the machine
`00-foundation.md` §5 names.

| target | number | how measured |
|---|---|---|
| emulated CPU rate | 1.2 × 486 MHz = **583.2 M instructions/s** | the core's own instruction counter over 60 s of emulated time |
| frame budget | 60 Hz at 1.2× = **13.9 ms** median | 600 consecutive frames, p50 and p99 from the core's frame timer |
| readback bridge | **≤ 3 ms/frame** at 640×528 | 600 readbacks, wall clock, same run |
| boot | a retail disc reaches its first VI frame in **≤ 10 s** from process start | one timestamp at start, one at first frame |
| memory | compressed state ≤ 64 MiB; process RSS ≤ 1 GiB with cards inserted and a 1.4 GB image open | task manager sample at 60 s |

Commands:

```text
cargo run --release -p tendy-gc-spike -- --disc <file> --frames 600 --readback
cargo run --release -p tendy-gc-bench -- --disc <file> --seconds 60
```

**S1's pass mark, and it is a gate:** boot a disc the user owns to its first VI frame, then hold
p50 ≤ 13.9 ms and p99 ≤ 20 ms over 600 frames at 1× with the readback bridge, audio draining, four
pads polled. If p50 lands between 13.9 and 33 ms, the route survives but v1 ships at 30 fps with a
status-line note. If the core cannot boot at all, **the route changes to A** — that decision is the
spike's output and is taken before S2 is written.

What breaks it: disc streaming (a game that reads a texture per frame), audio underruns when
48 kHz is resampled to a 44.1 kHz device, and any title that depends on exact DSP microcode the HLE
path does not implement. The spike records which it hit; the solve, not a guess.

### Result (GC.S1, 2026-12-12)

Five retail PAL discs (referred to only as "five retail discs"; no title, ID or path recorded), 600
frames each, release build, JIT, readback on, on the reference machine:

| gate | target | measured | verdict |
|---|---|---|---|
| boot | ≤ 10 s to the first VI frame | 0.9-2.8 s to the first frame; 4 of 5 reach a VI frame, one stalls in a pre-video loop | **pass 4 of 5** |
| p50 frame | ≤ 13.9 ms | 0.28-2.13 ms | **pass 5 of 5** |
| p99 frame | ≤ 20 ms | ≤ 4.9 ms | **pass 5 of 5** |
| readback | ≤ 3 ms | ≤ 0.71 ms | **pass** |
| memory | RSS ≤ 1 GiB | 1.63-1.74 GiB | **fail** |

- **The JIT is required for full speed, and it clears the frame gates.** The interpreter alone takes
  34-82 ms a frame; the JIT's 0.28-2.13 ms is 6.5-50× inside the budget, and the instruction counter
  itself made those numbers up to 34% pessimistic.
- **x86-64 builds ship the recompiler.** The app enables `gc-jit` for x86-64 targets
  (`app/tendyemu/Cargo.toml`); the back end is the in-tree `tendy-jit`, so nothing from the
  unlicensed jitastic repository is linked. Other hosts run the interpreter, at 34-82 ms a frame,
  12-29 fps. The JIT numbers above were measured with `--features gc-jit`, on the back end used
  before `tendy-jit`. See §11, CPU backend.
- **Only pre-gameplay screens were measured.** A logo is the only verified picture; no disc reached
  gameplay, streamed audio or completed a disc read, so GPU, vertex-JIT and DSP load in gameplay is
  an open risk. S10 re-measured it (below) and still could not reach gameplay.
- **The RSS failure is the image, not the core.** The whole disc stays resident; S4 must stream it
  and pass `RSS ≤ 1 GiB with a 1.4 GB image open`.
- **Verdict: build as planned (route B), not route A.** The capability gate is met; the route does
  not change.

### Result (GC.S10 re-measure, 2026-12-13)

The same five retail PAL discs (no title, ID or path recorded), release build with
`--features gc-jit`, 1,800 frames each — 30 s of emulated time, one run stretched to 7,200 — with
the app's two 512 KiB cards in the slots and readback on. The harness is the ignored test
`gameplay_gate_on_a_retail_disc` (`TENDY_GC_DISC`); it prints numbers only.

| gate | target | measured | verdict |
|---|---|---|---|
| boot | ≤ 10 s to the first frame | 3.4-3.5 s | **pass 5 of 5** |
| p50 frame | ≤ 13.9 ms | 1.12-2.60 ms | **pass 5 of 5** |
| p99 frame | ≤ 20 ms | 1.80-17.23 ms | **pass 5 of 5** |
| readback | ≤ 3 ms | inside the frame time (0.45 ms measured in S8) | **pass** |
| memory | RSS ≤ 1 GiB | ~255 MB peak working set, sampled every 200 ms | **pass** |

- **Still pre-gameplay, so this is not the row's gameplay measurement.** Each disc shows 1-4
  pictures and reads 1-3 MiB of its image, then stops: the same picture and no further disc read for
  the rest of the run, including the two-minute one. A generic START/A input pattern does not move
  it, so the core is stalled in early boot rather than waiting on a title screen. Gameplay, the
  GPU/vertex-JIT path and DSP load stay open (§12); the row's gameplay clause is **unmet and
  reported**, not quietly satisfied by these numbers.
- **The frame gates hold with room, and p99 is the one to watch.** The interpreter alone is 34-82 ms
  a frame (S1); the JIT's p50 is 1.1-2.6 ms and its worst p99 17.2 ms — inside 20 ms, with less
  headroom than S1's logo screens. Every run also holds one 150-383 ms frame (JIT warm-up or the
  first large disc read).
- **RSS is 255 MB, not 1.63 GiB.** S4's streaming closed S1's one failed gate: the image is read as
  the drive asks for it, not held resident.
- **States on a real disc**: raw 54,598,661-54,598,703 B with the app's two cards, compressed
  70 KB-2.07 MB, all far inside the 64 MiB cap (§7). They are pre-gameplay states, so they do not
  prove a loaded title's ratio.
- **The front end (S11)**: the drawer's GameCube page holds both card slots with their size, the
  GCI export, the disc in the drive by number and the four ports; the bar's `D:` slot names a
  GameCube disc by its six-byte ID (§6 row 13). The `gc` folder and a 512 KiB card per slot appear
  on a first run, and the card files are read on every open: the load now sits in
  `install_machine`, because a disc streams past the resident open path and a GameCube used to
  come up on two blank slots. The headless sweep of the owner's own five discs — read only, rows
  named A-E in the job's report and never committed here — reads 2 draws, 3 blank, 0 refused,
  0 crashed over 600 frames each: the same early-boot stall §9 and §12 already record.

## 10. Licence census and recommended route

| project | what it is | licence (verified) | how verified | borrowable |
|---|---|---|---|---|
| Dolphin | GC + Wii, C++ | GPL-2.0-or-later; aggregate GPLv3 | `COPYING` fetched: "Most of Dolphin's original source code is licensed under GPLv2+ … the entirety of this repository is compatible with the GPLv3 license"; per-file SPDX tags | **yes**, notices per file, whole binary GPL |
| gecko | GC + Wii, Rust | GPL-3.0, no "or later" statement found | `LICENSE` is the GPLv3 text; one file (`gekko/floating_point.rs`) carries a GPL-2.0-or-later SPDX header with a Dolphin copyright line; crate manifests carry no `license` field | **yes**, as GPLv3; keep that file's header |
| gecko path crates (`image`, `dff`, `disasm`, `memfs`) | disc reader, texture constants, disassembler, in-memory FS | GPL-3.0, same repository | the same `LICENSE` covers the workspace; no separate licence files | **yes**, under the same notice |
| gecko's embedded IPL stub | 4,664-byte `gc_custom_ipl.bin` from the `solstice` submodule, copied into a synthetic 2 MiB ROM | **none** — that repository has no licence file | the API reports no licence; four common licence filenames are 404 | **no**; delete the stub, boot from the DOL |
| Dolphin's GC boot fonts | Droid Sans derivatives, 266,104 B (260 KiB) | Apache-2.0 | `Data/Sys/GC/font-licenses.txt`: "based on Droid Sans … Apache License 2.0" | **yes**, notice kept |
| Dolphin's DSP ROM replacement (`dsp_rom.bin`, `dsp_coef.bin`) | Dolphin's own "Legal GC/WII DSP IROM replacement" v0.4, 8 KiB + 4 KiB, assembled from `docs/DSP/free_dsp_rom/dsp_rom.ds` and generated by `generate_coefs.py` — not a Nintendo dump | GPL-2.0-or-later; compatible with our GPL-3.0-or-later, so the combined binary is GPLv3 | upstream `Data/Sys/GC/dsp_rom_readme.txt`; identity check: Adler-32 of the byte-swapped IROM `0xe789b5a5`; last commit touching it `a5e2a0d97307ef146879a6f46a86d728a3ac2e97` | **yes** — optional LLE fallback only; `THIRD-PARTY-NOTICES.md` notice, a `docs/ports.txt` row, the licence text under `docs/third-party/`; v1's HLE needs no ROM |
| lazuli | GC, Rust | none detected | GitHub metadata, 277★ | no |
| rustcube | GC, Rust | Apache-2.0 | GitHub metadata, 44★ | on paper only; a work in progress |
| mango | GC, Rust | MIT | GitHub search metadata, 0★ | unproven, too small to matter |
| 240p Test Suite (Wii/GC build) | homebrew video test | GPL-2.0; the README and `LICENSE` give version 2, with no "or later" statement in the text read | `LICENSE` fetched | treat as GPL-2.0-only; v1 uses none of it |
| libogc examples | homebrew SDK and demos | Zlib-style | `LICENSE` fetched: "Permission is granted … to use, copy, modify … provided that …" | borrowable; v1 uses none of it |

**Recommended route: B, vendoring gecko's core.** The obligations it creates:

1. `docs/licences.md` gains a *Vendored and ported source* section: name, upstream commit, licence,
   path, what changed — one row for the gecko core and its four path crates, one for the wgpu fork
   if it is vendored.
2. `THIRD-PARTY-NOTICES.md` gains the GNU GPLv3 text once (already there after the relicence), the
   gecko copyright line, the upstream commit, and the Droid Sans notice if the fonts ship.
3. `scripts/third-party-licenses.py` gains a `VENDORED` entry for `crates/tendy-gc/vendor/`; the
   copyleft scan runs over it with the GPL policy, not the permissive one.
4. `app/tendyemu/tests/scrub.rs` gains one `PROVENANCE_ALLOWED` row per ported file, keyed by path,
   naming the notice. The gate change is `00-foundation.md`'s to specify; the file list
   is this file's to name.
5. The vendored tree carries each file's upstream header verbatim. No shortened or removed copyright
   line, ever.

**Licence arithmetic:** our code stays `GPL-3.0-or-later`; gecko is GPL-3.0-only; the combined binary
ships under **GPLv3**, which our "or later" grant permits. Recipients cannot lift the whole under a
later GPL; if that matters, one email to gecko's author requesting "or later" fixes it, and either
way it is not a blocker.

**Stays forbidden:** shipping an IPL, Nintendo's DSP ROM, a BIOS, a key or a game image; taking the
unlicensed IPL binary; describing a port as clean-room; adding a copyleft crate without its notice.
Dolphin's free DSP ROM replacement is allowed, with the notices in its §10 row. The scrub gate's
provenance rule applies to vendored code too.

## 11. Slices

Eleven slices, 1-2 weeks each. S1 is a gate: it can end the route.

| id | delivers | pass mark / test | size | depends on |
|---|---|---|---|---|
| **S1** | feasibility spike: vendored core builds in a scratch crate, boots a user disc headless, renders offscreen, reads back | §9's pass mark; prints p50/p99, boot time, RSS; on failure the route becomes A | M | — |
| **S2** | `crates/tendy-gc`: `GcMachine` implements `Machine`; the whole §6 table | `boots_a_synthetic_dol`, `ai_produces_48k` | L | S1 |
| **S3** | detection, loader, settings, refusal screens, folders | `detects_the_gamecube_magic`, `refuses_the_wii_magic`, `refuses_a_truncated_disc` | M | S2 |
| **S4** | disc images: raw `.iso`/`.gcm`, `.rvz` reader, file table, DOL, per-game keys; the image is streamed, not held resident | `reads_a_synthetic_rvz`, `reads_the_file_table`; **RSS ≤ 1 GiB with a 1.4 GB image open** | M | S3 |
| **S5** | memory cards: `.raw` per slot, format, write-back, GCI export | `memory_card_round_trips`, `two_cards_are_independent` | M | S2 |
| **S6** | four pads, analog triggers, rumble, key map, per-system bindings | `four_pads_report_independently` | M | S2 |
| **S7** | audio: 48 kHz path, resampling, underrun handling, volume | `ai_produces_48k`, `no_underrun_over_600_frames` | M | S2 |
| **S8** | present path: readback at ≤ 3 ms, `Picture::GAMECUBE`, aspect and fit; the shared-texture tail is optional | `readback_under_3ms` | M | S2 |
| **S9** | IPL optional: boot menu when supplied, direct boot when not, refusal wording | `boots_without_ipl`, `refuses_ipl_boot_without_ipl` | S | S3 |
| **S10** | save states, size guard, rewind probe, multi-disc | `state_size_is_measured`, `over_64_mib_is_refused`; the disc-swap tail adds `swap_disc`; §9's gate re-measured (S10: pre-gameplay; gameplay still unreachable, §9) | M | S2, S5 |
| **S11** | front end: menu rows, status line, first run, headless sweep, notes | `gamecube_opens_from_the_menu`; local sweep of the user's own discs, results never committed | S | S3-S10 |

Total: four to six months for a playable core at 1× with the app wired, **if S1 passes**. The old
file's G1-G6 estimate (six L slices) assumed writing the core; this list assumes buying it.

### CPU backend (#259)

`[gc] cpu = "auto" | "jit" | "interpreter"`, default `auto`; the drawer's **CPU** row writes the
same key. It is console-wide and read before a disc boots.

| value | build has `gc-jit`, x86-64 host | otherwise |
|---|---|---|
| `auto` | recompiler | interpreter |
| `jit` | recompiler | interpreter, and one notice line saying why |
| `interpreter` | interpreter | interpreter |

Any other word is `auto`, with a one-line settings notice. The app enables `gc-jit` on x86-64
targets, so every normal build and release there has the recompiler; `tendy-gc` on its own leaves
it off, which keeps a build without it (the gate and CI lint that one).

`[gc] dsp = "auto" | "jit" | "interpreter"`, default `auto`; the drawer's **Audio CPU** row writes
it. The words mean what they mean for `cpu`, with one addition: the DSP recompiler also needs the
machine's CPU backend to be the recompiler, so `cpu = "interpreter"` interprets both. `jit` where
the recompiler cannot be had gives the same notice line as `cpu`; any other word is `auto`, with a
one-line settings notice. The owner has run it on a real disc; the automated comparison with the
interpreter uses synthetic programs only. A bug in it can close the app or make sound wrong, and
`dsp = "interpreter"` is the way out.

- The backend is chosen before the machine boots. `Cpu::Jit` exists only in x86-64 builds with
  `gc-jit`; elsewhere `tendy-jit` compiles and `Jit::new` answers `Unsupported`.
- An interpreter-mode machine generates no host code (the vertex recompiler is built on first use).
- **There is no fallback after boot.** A recompiler bug, or a failure to allocate executable memory,
  can still close the app. `interpreter` is the escape hatch.

## 12. Open questions

- **Does gecko's compatibility clear the bar?** Partly: S1 booted five retail discs, four reached a VI
  frame and none reached gameplay (§9). S10 re-measured on the same five: the frame gate holds with
  room and RSS is fixed by streaming, but every disc still stalls in early boot after 1-3 MiB of
  reads, so gameplay itself is unreached and the question stays open. It is settled by the boot
  stall, not by a state slice.
- **Is the missing MEM2 bank a blocker?** Recommended: S1 includes at least one title that streams
  textures through `$9000_0000`; if the core cannot, port the 16 MiB bank as S2's first task.
- **Vendor the wgpu fork or carry patches?** Recommended: vendor at a pinned commit; a branch is not
  a version.
- **Is a GPLv3-only combined binary acceptable?** Recommended: yes; it costs nothing the owner sells.
- **Readback first, shared texture later?** Recommended: yes; 3 ms is affordable and the wgpu app
  migration is its own decision, not GameCube's.
- **PAL frames 640×576 or a 640×528 letterbox?** Recommended: 576, VI-scaled, so the picture fills
  a PAL window; NTSC stays 528 inside 480 lines.
- **Multi-disc in v1?** Recommended: no; one contract method, one slice, S10's tail.
- **Do we take Dolphin's SDK-free boot path or boot the IPL always?** Recommended: direct boot by
  default, IPL for the menu only.
- **Where does the vendored tree live?** Recommended: `crates/tendy-gc/vendor/`, one directory, one
  census row, not scattered.
