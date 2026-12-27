# Changelog

TendyEmu's user-visible changes, newest first. `scripts/changelog.py` assembles
each release from `changelog.d/`.

## 0.5.0

**Highlights:** six more systems (Nintendo 64, Nintendo DS, GameCube, Virtual Boy, Game & Watch and Pokemon Mini), add-on support (64DD, Sufami Turbo, Satellaview, e-Reader), a gamepad now works the menu, GameCube discs open straight from `.zip` and `.7z` archives, and many new options. GameCube and Nintendo DS support is early. There is no 0.4.0 release. Save states made with 0.3.0 for the NES, Super NES and Game Boy Advance do not load in this version.

### Added

- Nintendo 64: cartridges (`.z64`, `.v64`, `.n64`, `.rom`) with Fast3D, F3DEX, F3DEX2, L3DEX, L3DEX2 and S2DEX graphics, sound, cartridge saves (EEPROM, SRAM, FlashRAM), Controller Pak, Rumble Pak, save states and rewind (#170, #175, #176).
- 64DD: disks open on the Nintendo 64 once you supply the IPL ROM. Writes go to a copy in the saves folder; your disk image is not changed. Rewind is off while a disk is in the drive.
- Nintendo DS (early; some games do not show a picture): cartridges (`.nds`, `.srl`) start without any BIOS files, with 2D and 3D graphics, sound, touch by mouse, a microphone key, a lid, four screen layouts, cartridge saves, save states and rewind. You can optionally use your own firmware and BIOS files. No wireless.
- Nintendo DS: encrypted cartridges need your own key table in `ds/key1.bin`, and DSi mode needs your own DSi BIOS and NAND files. Both have only been tested with made-up data, not real files.
- GameCube (early; expect some discs not to work): `.iso`, `.gcm` and `.rvz` discs, four controllers, rumble on Windows, memory cards with GCI export, disc swapping, save states, and an optional boot menu if you supply the IPL ROM. The window needs Vulkan, DirectX 12 or Metal; if your graphics driver cannot run GameCube games, the disc is refused with a message. On DirectX 12 the picture can pause for a few seconds the first time a game uses a new effect. No rewind. Wii discs are not supported.
- GameCube discs inside a `.zip` or `.7z` are unpacked once, with progress on screen (Esc cancels), and open at once after that. The Folders page shows the space they use and can clear them.
- GameCube: x86-64 builds (both release downloads) recompile the main processor and the audio processor for speed. If the app closes or sound is wrong, set the **CPU** or **Audio CPU** row to the interpreter.
- Virtual Boy (`.vb`, `.vboy`): anaglyph, side-by-side or single-eye view, sound, battery saves, save states and rewind.
- Game & Watch (`.gnw`): sixteen models, with sound, save states and rewind.
- Pokemon Mini (`.min`): a free BIOS is built in (you can use your own), with sound, shake button, saves, save states and rewind.
- Super NES: Sufami Turbo mini cartridges (needs the base cartridge) and Satellaview (needs the BS-X BIOS; nothing is received over the air).
- Game Boy Advance: the e-Reader cartridge runs and saves. Ordinary card dumps cannot be scanned yet.
- A gamepad works the menu: Start + Back opens and closes it, the D-pad or left stick moves, A selects, B goes back. You can set up pad buttons on the Input page and turn pad input off.
- Gamepads on Linux: new, and not yet tried with a real pad.
- Start screen: an **Open game...** button, recent games, and the playing keys.
- The mouse works the menu; `/` filters a menu page as you type; a **Keyboard shortcuts** page lists every window key.
- Debugger (`F12`) with registers, code, memory and breakpoints, for Game Boy, Game Boy Advance, NES, Super NES, Nintendo 64 and Nintendo DS.
- Run-ahead (0 to 4 frames) to cut input delay, for Game Boy, Game Boy Advance, NES, Super NES and Nintendo 64.
- Record your button presses from power-on and play them back (#51).
- Achievements, offline only: there is no login and nothing is downloaded or uploaded; achievement files you put in the `achievements` folder are read. Includes a list (`D`) and hardcore mode (#52).
- Cheats: Game Boy, Game Boy Advance, NES and Super NES code lists, switched on and off while you play.
- A CRT screen filter for every system, and an old-TV colour bleed effect for the NES.
- Picture and sound options: smooth motion (no tearing), skip pictures when too slow, sample rate, per-channel mute (Game Boy and Super NES), Game Boy palette and LCD filter.
- Recording with `F9`, frame stepping while paused (backtick key), fullscreen with `Alt+Enter`, a frame-time readout, `--version` and more command-line options.
- Game Boy: link cable between two windows on the same computer.
- Game Boy Advance: you can use your own BIOS image.
- Super NES: mouse, Super Scope and multitap; a per-game board override for wrongly labelled files; 512-wide and 239-line pictures.
- NES: more cartridge boards, `.unf` files, NSF music with all the expansion sound chips, PlayChoice-10 and Vs. System support, four players, Zapper, paddle, Power Pad and Family BASIC keyboard.
- NES: region choice (PAL), picture cropping and palettes, a sound mixer with equalizer, replay history, high-resolution packs, FDS disk side swapping (`F10`), and debugging viewers and loggers.

### Changed

- TendyEmu is now licensed under the GNU General Public License, version 3 or later. Releases 0.1.0 to 0.3.0 stay under MIT OR Apache-2.0.
- Save states: NES, Super NES and Game Boy Advance states from 0.3.0 and earlier are not loaded. The message says which version could read them. Game Boy states still load. In-game saves are separate files.
- The menu is reorganised into This game, Video, Audio, Input, System and Setup pages, with plainer words and less-used rows under **Advanced**. Your old `config.toml` still loads.
- Resetting a running game, and saving over a filled state slot, now ask for a second press.
- `Esc` on a "file refused" screen goes back to the start screen instead of quitting.
- The NES now has nine state slots, and every system keeps one backup of a state you save over.

### Fixed

- Closing the window now writes the game's battery save. Before, a save made since opening the game could be lost.
- Dropping a file on the window now works on Windows.
- Super NES: some Super FX games no longer stall on a blank screen or flicker to black while loading.
- NES: a button pressed at just the wrong moment is no longer read a frame late; Namco 163 music is at the right volume.
- Pausing, resetting or loading a state no longer plays leftover sound first.
- Saving settings keeps your comments and unknown keys in `config.toml`.
- Recent files with unusual characters in their path reopen; oversized or damaged save states are refused with a plain message.

## 0.3.0

### Added

- Super NES: the DSP-n cartridges run when their firmware is in the `snes/firmware` folder and the new "Firmware" setting (or the game's own settings) names it; until then they refuse in one line that says so.
- Super NES: all seven SA-1 cartridges draw a picture.
- Super NES: five of the six Super FX cartridges draw their own intro or title picture intact; one still shows a black screen.
- Super NES: the two S-DD1 cartridges load and draw, with the cartridge decompressing the graphics the game DMAs out of ROM.
- Super NES: the two CX4 boards now run, with the cartridge's own program doing the work off the 3 KiB data ROM loaded through the Firmware setting.
- Super NES: ST010 cartridges now run behind the existing Firmware setting, and the chip's 4 KiB of on-chip RAM is the cartridge's battery save.
- Super NES: OBC1 cartridges load and run; the chip's sprite-attribute ports now reach the cartridge's 8 KiB of battery RAM.
- Super NES: the SPC7110 coprocessor's decompressor, direct data-ROM reader, multiply/divide unit and the real-time clock on the $F9 board now run, so cartridges that use them load instead of being refused.
- Super NES: MSU-1 images now play their CD-quality music and read their data files from the `.msu` and `.pcm` files beside the cartridge.

### Fixed

- Super NES: a DMA channel set to copy from the I/O ports into memory now works; before, that transfer did nothing.

## 0.2.0

### Changed

- Rewind brings the picture back with the game: every snapshot keeps the frame that was on screen, so a step back moves the screen on every system, not only the ones whose save state carries its pixels.
- With rewind off, holding the rewind key says `Rewind is off` in the status bar, once per hold.
- `[gb] rewind` is gone: the one span key is `rewind_seconds` (in `[app]`, or a system section). A config file that still has the old key loads without a complaint.

### Fixed

- GBA: a BIOS clear, `CpuSet`/`CpuFastSet` and the 256K WRAM's wait states now cost what the hardware costs, so an interrupt or an H-Blank DMA that falls due inside one happens there, and a cartridge that writes `4000800h` gets the speed it asked for (#56).
- Escape on the ERROR screen quits the app; Enter still opens a ROM.
- The drawer gives the loaded game's file name and the page title a line each, so the two no longer overlap.
- Fast-forward no longer queues sound: above 1x the mixer drops it, and releasing the key has the sound back in sync with the picture instead of up to twenty seconds behind it (#129).
- With the status bar off, a save, load, screenshot, recording or settings failure now shows as an error line above the picture's bottom-right corner instead of nothing (#130).
- Loading a save state no longer changes which controllers are plugged in: the session's devices stay, and only the attached device's own state comes back (#131).

## 0.1.0

### Added

- Workspace scaffold: eight crates, the real tendy-core contract with the save-state container,
  zero-value detection stubs, and a binary that opens no window yet (#4).
- Inertness harness: one pin probe per source core, `baselines/pins.toml`, per-file test counts, and the pin-file parser (#5).
- SPC: one SPC700 and one S-DSP in `tendy-spc`, shared by the Super NES APU and the SGB sound
  path — the two copies are gone, each host passes its own clock unit and state layout, and a
  ROM-free synthetic sound pin (peak 0.44) proves both hosts byte-identical across the move (#6).
- Game Boy: the DMG, CGB and SGB machine imported behind `tendy_core::Machine` — CPU, PPU, APU,
  cartridge mappers, CGB, SGB commands, borders and sound, boot ROM, cheats, debugger, palettes,
  saves, checksum, link — with the source's tests and every pin in `baselines/pins.toml`
  reproduced exactly (#7).
- GBA: the Game Boy Advance core moves into `tendy-gba` unchanged — ARM7TDMI, Thumb, the bus,
  cartridge header, PPU, sound and the BIOS sound driver, DMA, timers, IRQs, serial and link,
  saves and RTC, and the HLE BIOS — behind the `Machine` wrapper, with the source's tests and the
  `gba/minimal` pin reproduced exactly (#8).
- NES: the machine moves into `tendy-nes` unchanged — the core, every mapper, APU/PPU, FDS and
  NSF, movies, run-ahead, HD packs, cheats, the debugger and the trace — behind the `Machine`
  wrapper, with the inertness harness reproducing every `nes/*` pin (#9).
- Super NES: the machine imported from `snes-rust` at `bf3c60b` — 65816, PPU, DMA/HDMA,
  cartridge boards, header scoring and coprocessor refusals — behind the `tendy-core` wrapper,
  with the source's inertness pins reproduced exactly (#10).
- Scrub: the imported Game Boy Advance, Super NES and SPC700 sources read as project code — no
  internal job or ticket numbers, private-repo paths, tooling names or process vocabulary left in
  comments, doc-comments or assertion messages, and the SNES halt-probe baseline key renamed (#11).
- Detection: header signatures for iNES, NES 2.0, UNIF, both FDS forms, NSF, Game Boy Advance,
  Game Boy with its CGB/SGB flags, and Super NES by header score, including copier headers (#12).
- Detection: the extension table and its fallbacks — every SPEC §3 extension maps to a system
  and format, a signature still beats the extension with a one-line notice, and unknown files
  are refused (#13).
- Detection: zip and 7z archives open the first entry with a known ROM extension, else the first
  entry whose header matches, and are refused when no ROM is inside (#14).
- App: one `tendyemu` window for every system, with the drawer menu, status bar, file picker and
  recents list shared across cores — a ROM opens from the command line or the menu, and recents
  mix systems and reopen the right core (#15).
- App: the drawer asks the running core what it supports and hides any row whose feature that
  core does not report, so one window never offers another system's tools — a Game Boy game shows
  no NES disk swap, and the Super Game Boy's border and sound rows appear only when the core has
  them (#16).
- App: keyboard bindings are stored per system and rebind from the Input page, and an XInput pad
  merges with the keys, so every core's buttons are reachable without setup (#17).
- App: every system's picture is drawn at its own native shape and scale — 160x144, 256x224 (a
  Super Game Boy border, or a Super NES), 240x160 and 256x240 — and switching games resizes the
  window, with whole-multiple scaling and the NES's 4:3 aspect option (#18).
- Sound: one output stream shared by every system — the app asks the card for the `audio_rate`
  setting's rate and keeps playing through a refusal with a one-line notice, each core's own rate
  is converted with a windowed-sinc filter, and a fill controller holds the queue steady, so a
  game plays without gaps at normal speed and switching systems never restarts the sound (#19).
- App: opening a ROM for another system in the same window writes the running game's battery, drops
  its rewind history and any recording in progress, and starts the new core on the same audio stream
  — one session from Game Boy to SNES to NES to GBA with no restart (#20).
- Settings: one `config.toml` with a section for each system, per-game overrides, and a folder per
  system for saves, states, screenshots and recordings that a fresh install creates (#21).
- Save states: every slot is a `TNDY` container tagged with its system, so a state from another
  core is refused with one plain line instead of a crash; each core's own states round-trip byte
  for byte, with a PNG thumbnail beside every file (#22).
- First run: if an earlier app's folder is found, offer once to copy its settings, recents, keys
  file, battery saves and states into this app's folders. The old files are only read, never
  moved, and either answer (copy or skip) stops the offer for good (#23).
- Capture: rewind, screenshots and short WAV, GIF, MP4 or AVI recordings work for a game of every
  system, written through the shared machine interface under the system's recordings folder (#24).
- `docs/parity/gb.md` lists every Game Boy feature as reachable or a sized gap, and `tests/gb_parity.rs` checks the reachable ones against the app (#25).
- Parity: every feature of the old NES app is listed in docs/parity/nes.md as reachable or as
  a gap, and tests/nes_parity.rs reads the list back to check the drawer page, key or loader path
  each reachable row names (#26).
- Tests: the old NES front-end tests that did not come across are recorded in
  baselines/dropped-tests-nes.txt with the test that covers each one now (#26).
- Parity: the Super NES app's feature list now lives in `docs/parity/snes.md`, with every row
  marked reachable or as a sized gap, and a test keeps the list true (#27).
- Sweep: `tendyemu --headless --frames N <file-or-folder>` runs a ROM, or a whole folder, through
  detection and its core with no window, and reports draws / blank / refused per system, so the
  library sweep can be compared with what each earlier app last measured (#28).
- Soft patches: an IPS, BPS or UPS patch file beside a ROM is applied when the game opens, on every system.
- Release archives can carry every linked dependency's licence notice: `scripts/third-party-licenses.py` writes `THIRD-PARTY-LICENSES.txt` from the 139 third-party crates linked into the binary, exits non-zero on a copyleft or missing licence, and appends the notice for the ProggyClean font macroquad embeds (#32).
- Downloads: every version tag is built for Windows and Linux on GitHub Actions, and the Releases page
  carries the archives with a SHA256SUMS file and these notes (#33).
- CI runs fmt, clippy and the test suite on Ubuntu and Windows for every push and pull request (#34).
- The README is written for players: what TendyEmu runs, a screenshot of every system from free
  test and homebrew ROMs (credited in `docs/images/CREDITS.md`), install and first run, file types,
  keys, where settings, saves, states and screenshots live, known limits, and where new versions
  are announced (#31).
- Drawer: a row can now belong to one console, so a console-only option stays off the other
  consoles' menus (#80).
- A Speed row on the Emulation page picks 0.25x, 0.5x, 1x, 2x, 3x or 4x; the choice is remembered across runs, and the bar shows the slowed speeds as 0.25x and 0.5x instead of 0x (#83).
- Command line: `--help` lists every flag, an unknown flag is refused by name with exit code 2, and
  `--scale N`, `--fullscreen` and `--no-audio` start the window the way they say (#84).
- App: a "Reset keys" row on the Input page asks once, then puts every button back to the
  built-in table for the running system, so a custom layout can always be undone (#87).

### Changed

- Build: the audio module now imports its device library itself, so the crate-wide placeholder
  import is gone; nothing the player sees changes (#77).
- Settings: the app reads the settings file itself, so a saved volume or rewind length is the one
  in force, without a restart (#77).
- Display: scale, fullscreen, integer scaling, the NES aspect and the status bar are saved in the
  settings file and survive a restart; turning the bar off gives its height back to the picture,
  and an empty window no longer shows a made-up frame rate (#77).
- Settings: scale, fullscreen and integer scaling have one owner under Video > Display; the
  Emulation page's THIS GAME rows are labelled `(this game)` and show `(inherit)` until the game
  overrides them (#77).
- Save states: F5 and F7 save and load the slot the State page names, the chosen slot is remembered
  across restarts, and the slot's saved picture is drawn beside the drawer (#77).
- Keys: when a game button is bound to one of the window's keys (P, M, Tab, F1, F2, F3, F5, F7,
  Escape), the button wins and the window's own action is skipped, so one press does one thing
  (#77).
- Rewind: holding Backspace steps the picture back through the saved snapshots while the key is
  down; releasing it resumes play, and the buffer's length follows the `rewind_seconds` setting
  (#77).
- Rewind: hold F8 to step the picture back on every system; Backspace still rewinds where no game
  button holds it, and the Rewind row names the keys that work (#78).
- Keys: the app's own keys (P, M, Tab, F1, F2, F3, F5, F7, F8 and Escape) can no longer be bound to a game button — a rebind refuses one with a one-line notice and the button keeps its key, and a keys file that names one gives that button its default back with one notice, so pause, the drawer, speed, states, rewind and fast-forward always work (#79).
- Sound has a Volume row (0-100, steps of five) and a Mute row; both are remembered across runs, and the bar says MUTE while the mix is silenced.
- M mutes the sound instead of opening the drawer; Escape and F1 still open it.
- R resets the running game without a question and without the drawer: the console goes back to
  power-on, the rewind ring is dropped (walking back into the timeline before a reset would be a
  different game), and the bar says reset.
- F6 takes a screenshot and writes the next numbered PNG under the system's screenshots folder
  (DESIGN §6.3, owner decision Q7: per-system folders, nothing beside a ROM), naming the file in
  one notice; the Video > Take screenshot row is the same path and now shows its key.
- F1 toggles the status bar instead of opening the drawer. F11 and Escape open and close the
  drawer; F1 writes the same status_bar setting the Emulation row does, so the key and the row
  can never disagree.
- The status bar says REW in the speed slot while a rewind key is held, as the GB front end did.
- P, M, R, F1, F2, F3, F5, F6, F7, F8, F11 and Escape are reserved: a custom key layout can no
  longer take the window's keys away.

### Fixed

- The Emulation page no longer offers a GBA BIOS row: the Advance core runs its built-in BIOS,
  so the row only stored a setting that did nothing. A `[gba] bios` line in an old config file
  still loads without complaint (#70).
- Super NES: save states are real — every device is serialised in one fixed order, older,
  foreign and truncated states are refused without a half-load, and the frame, audio and state
  round trip is proven, including a save taken mid-frame (#71).
- Super Game Boy games show their 256x224 border, and play SGB sound when the SGB sound ROM setting names a cartridge image.
- FDS games open: the FDS BIOS row in the Emulation page is used when a disk is opened, `.fds`,
  `.qd` or a zip holding one starts on side A, and a disk with no BIOS refuses in one line that
  names the row to set (#86).
- Game Boy: the console (auto, DMG, colour, SGB) and boot ROM (off, built-in, a file) rows in
  the Emulation page are applied when a game opens. A cartridge that cannot run on the chosen
  console falls back to Colour with one notice, and a bad boot ROM file refuses in one line that
  names the file and the row to fix (#88).
- A battery save held open by another program is retried for about a second instead of failing
  at once, and the previous save is never truncated (#89).
- Windows: the app starts on a clean PC, because the C runtime is linked into the executable and
  the Visual C++ Redistributable is no longer needed (#33).
