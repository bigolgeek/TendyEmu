# TendyEmu

[![CI](https://github.com/bigolgeek/TendyEmu/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bigolgeek/TendyEmu/actions/workflows/ci.yml)

One emulator for the Game Boy, Game Boy Color, Super Game Boy, Game Boy Advance, NES, Super
NES, Nintendo 64, Virtual Boy, Game & Watch, Pokemon Mini, Nintendo DS and GameCube, with the
Sufami Turbo, Satellaview, e-Reader and 64DD add-ons. Open a game and TendyEmu reads the file's
own header to pick the machine — there is no core to choose and no plugin folder to manage.

## Screenshots

Every picture below is TendyEmu running a free test or homebrew ROM; the sources and licences
are in [docs/images/CREDITS.md](docs/images/CREDITS.md).

![Game Boy: the dmg-acid2 test ROM](docs/images/gameboy.png)
![Game Boy Color: the cgb-acid2 test ROM](docs/images/gameboy-color.png)
![Super Game Boy: dmg-acid2 with the SGB border](docs/images/super-game-boy.png)

![Game Boy Advance: MeteoRain](docs/images/game-boy-advance.png)
![NES: Nova the Squirrel](docs/images/nes.png)
![Super NES: Gothicvania](docs/images/super-nes.png)

![The Video page of the drawer menu, on the start screen](docs/images/drawer.png)

## Install

Builds for Windows and Linux are published on the
[Releases page](../../releases): download `tendyemu-<version>-<target>.zip` on Windows or
`tendyemu-<version>-<target>.tar.gz` on Linux, unpack it anywhere and run `tendyemu`
(`tendyemu.exe` on Windows). Nothing is installed system-wide and no administrator rights
are needed.

The Linux build needs ALSA for sound and a desktop with OpenGL (X11 or Wayland); on Debian or
Ubuntu that is the `libasound2` and `libwayland-client0` packages, which desktop installs already
have. It runs on glibc 2.35 or newer (Ubuntu 22.04 and later).

## First run

Start TendyEmu with no game and an empty window appears with an **Open game...** button:
click it, or drop a file on the window, and the game opens. Press `Esc` for the menu at any
time — `F11` opens the drawer too — and choose **Open game...** there. You can also name a
game on the command line:

    tendyemu path/to/game.sfc

If a file is refused, the window says why: `Enter` or the **Open game...** button opens
another file, and `Esc` goes back to the empty window. The drawer's **Quit** row is the one
way to quit the app.

The last ten games stay under **Recent games**. If the settings or saves of the earlier
`gb-rust`, `snes-rust` or NES apps are found, the Setup page offers to copy them once.

The drawer has six settings pages: **This game** (pause, reset, save states, rewind, cheats,
link cable and the other rows for the game in play), **Video**, **Audio**, **Input**, **System**
(firmware, BIOS and model rows, with a **System** selector on top for the system you want to
look at when no game is open, and the hardware tuning under **Advanced**) and **Setup**
(folders, config file, first-run copy and logs). System rows that only reach the console on
the next open say "(on next open)"; rows that need the window started again say "(next start)".
The selected row's description wraps onto two lines at the bottom of the drawer, and a row
with a shortcut shows its key on the right (for example **Save state F5** and **Reset R**).
**Keyboard shortcuts** on the Main menu lists every window key in one place. A page longer
than the drawer scrolls with `PageUp`/`PageDown` or jumps with `Home`/`End`, and a slim
scrollbar shows how much is left below.

## What it opens

| Machine | Files |
|---|---|
| Game Boy, Game Boy Color, Super Game Boy | `.gb`, `.gbc`, `.sgb` |
| Game Boy Advance | `.gba`, `.agb` |
| NES | `.nes`, `.unf`, `.unif`; `.fds` and `.qd` with an FDS BIOS; `.nsf` for music |
| Super NES | `.sfc`, `.smc`, `.swc`, `.fig` |
| Nintendo 64 | `.z64`, `.v64`, `.n64`, `.rom` (recognised by the file's header) |
| Virtual Boy | `.vb`, `.vboy` |
| Game & Watch | `.gnw` |
| Pokemon Mini | `.min` |
| Nintendo DS | `.nds`, `.srl` |
| GameCube | `.iso`, `.gcm`, `.rvz` |
| 64DD | `.ndd`, `.d64` (needs the IPL ROM) |

`.zip` and `.7z` archives open too: TendyEmu takes the first ROM it finds inside. The system
comes from the file's header, not its name, so a misnamed file still opens as what it really
is; the status bar says so.

A GameCube disc inside an archive is unpacked once, to `cache/discs/` in TendyEmu's data folder
(`%APPDATA%\tendyemu` on Windows), and opens at once after that. A disc takes up to 1.5 GB
there; **Clear unpacked discs** on the Setup menu's **Folders** page frees it. A half-unpacked
file left by a crash is removed by a later unpack, once it is a day old. The older disc
containers `.wia`, `.ciso`, `.gcz` and `.tgc` are refused with a line saying to convert the image;
`.minc` (colour Pokemon Mini) and `.app` (DSiWare) are refused too.

Add-ons ride on the console they plug into:

- **Sufami Turbo** mini cartridges and **Satellaview** data packs are Super NES files; the base
  cartridge and the BS-X BIOS are chosen with the **Console start-up file** setting, per game or for the
  section.
- **e-Reader** cards open as Game Boy Advance cartridges; with one running, **Insert card
  scan...** on the **Main menu** feeds it a card picture. It only takes an already-decoded picture:
  ordinary `.raw`/`.bin` card dumps cannot be scanned yet.
- **64DD** disks open on the Nintendo 64 once the IPL ROM is set as the **Console start-up file** row
  under **System** (**Main menu > Insert disk...** puts a disk in the drive).

## Controls

Each system keeps the layout its own app used. The drawer's **Input** page rebinds a
button; the change is written to that system's `keys.txt`, and **Load keys file...** reads
one back. The same page shows the **Gamepad** switch, whether a gamepad is connected, and a
rebind row for every button of the system in view: press Enter on one, then press the pad
button to give it. Gamepad changes are written to `<system>/gamepad.txt`, and **Reset gamepad
buttons** (pressed twice) puts them back. A fresh install opens the drawer with a **Keyboard**
and **Set up gamepad** Controls step while no keys or gamepad file exists for the system in
view.
A key bound to a game button is kept by the game, so pressing it never also fires a window
hotkey; the notice says which key and where to change it.

A gamepad works the menu too:

| Gamepad | What it does |
|---|---|
| Start + Back (Select) together | open and close the drawer (press both within a third of a second, with no face button or bumper held; if you were too slow, keep one down and tap the other again); the game gets no pad input while it is open |
| D-pad or left stick | move, and change a value left or right; hold up or down to repeat |
| A | select or change; with no game loaded, open the first recent game |
| B | back one page, or close the drawer from the top page |

While the window is in the background the pad does nothing, in the game too.
Any connected pad works the menu and the start screen; over a running game only player one's opens the menu.
Player one is the first pad; while that is missing, the lowest-numbered pad there is (Windows numbers
them 1 to 4). A pad that takes over brings nothing already held into the game. In a four-player game
(GameCube, Nintendo 64, NES with the Four Score) only a single pad is moved up, and not once a player
one pad has been seen, so a flat battery does not move player two into player one's place.
While a disc unpacks only B does anything: it cancels, as Esc does.
On Windows the Guide (Home) button is not seen; use Start + Back.

| Button | Game Boy / Advance | NES | Super NES |
|---|---|---|---|
| D-pad | arrow keys | arrow keys | arrow keys |
| A | `Z` | `X` | `X` |
| B | `X` | `Z` | `Z` |
| X | `Q` | `Q` | `S` |
| Y | `W` | `W` | `A` |
| L | `A` | `A` | `Q` |
| R | `S` | `S` | `W` |
| Start | `Enter` | `Enter` | `Enter` |
| Select | `Backspace` | `Right Shift` | `Backspace` |

The later machines keep their own pads:

| System | Default keys |
|---|---|
| Nintendo 64 | D-pad arrow keys; A `Z`, B `X`; L `A`, R `S`; Start `Enter`, Select `Backspace`; C-buttons `I`, `U`, `J`, `L`; Z `C` |
| Virtual Boy | D-pad arrow keys; A `Z`, B `X`; L `Q`, R `W`; Start `Enter`, Select `Backspace`; right D-pad `I` (up), `K` (down), `J` (left), `L` (right) |
| Game & Watch | Left and Right arrow keys; A `Z`, B `X`; Time `Backspace` |
| Pokemon Mini | D-pad arrow keys; A `Z`, B `X`, C `S`; Power `Enter`; shake `Q` |
| Nintendo DS | D-pad arrow keys; A `Z`, B `X`, X `S`, Y `A`; L `Q`, R `W`; Start `Enter`, Select `Backspace` |
| GameCube | D-pad arrow keys; A `Z`, B `X`, X `S`, Y `A`; Z `C`; Start `Enter` |

On the DS the mouse or a click on the lower panel is the touchscreen, the microphone is a key
you pick on the Input page (it has none by default), and the **Close lid / Open lid** row under
**Nintendo DS** on the **This game** page closes and opens the lid. A **Lid** key on the Input
page can toggle it too; it has no default and is stored in `[ds] key_lid`. Gamepads work through
XInput on Windows: the pad, four players and the analog stick where the machine has them. On
Linux they are read from `/dev/input/js0` to `js3`; that has not been tried with a real pad yet.

The window keys work everywhere:

| Key | What it does |
|---|---|
| `Esc`, `F11` | open and close the drawer |
| `Alt+Enter` | fullscreen on and off; leaving it gives the window its old size back |
| arrow keys, `Enter` | move around the drawer and open a row; the mouse works too |
| `/` | filter the open drawer page by typing; `Enter` keeps the filter, `Esc` clears it. Typed letters go to the filter, never to a game hotkey or the game |
| `PageUp`, `PageDown` | move a page in the drawer; while the history bar is up, step a frame |
| `Home`, `End` | jump to the top or bottom of the drawer; while the history bar is up, step a second |
| `Enter`, `H` | `Enter` resumes from the frame the history bar shows; `H` opens and closes the bar |
| `P` | pause and resume |
| `R` | reset the game; with a game running, press `R` again to confirm |
| `M` | mute the sound |
| `F1` | show and hide the status bar |
| `F2`, `F3` | speed the game up, slow it down |
| `[`, `]` | step the speed down and up |
| `Tab` | fast-forward while held |
| `F5`, `F7` | save and load the selected state; `F5` over a filled slot asks for a second `F5` and keeps the old state as `.bak` |
| `F8` | hold to rewind |
| `F6` | take a screenshot |
| `F9` | start and stop a recording |
| `F10` | swap the FDS disk side |
| `D` | open and close the achievements list |
| backtick (`` ` ``) | step one frame while paused |
| `F12` | open and close the debugger (machines that answer it) |

## Where your files live

Settings, saves, states and screenshots go in one folder per user:

| System | Folder |
|---|---|
| Windows | `%APPDATA%\tendyemu` |
| Linux | `$XDG_CONFIG_HOME/tendyemu`, or `~/.config/tendyemu` when that is unset |

Inside it:

- `config.toml` — the settings, written by the app.
- `recents.txt` — the Recent games list.
- `ds/key1.bin` — your own NDS ARM7 BIOS KEY1 key table (`0x1048` bytes, from BIOS offset
  `0x30`). Encrypted DS cartridges boot in DS mode when this file is present: the loader reads
  the table and boots through the core path (`Nds::new_with_key1`), which decrypts the 2 KiB
  secure area, fills the decrypted ARM9 segment into main RAM, and keeps the key on the
  cartridge for the KEY1/KEY2 command phases (`3Ch`, `4llll`, `1llll`, `2bbbb`, `6llll`,
  `Allll`, `B7`, `B8`). Validated so far with synthetic key tables and images only; a real BIOS
  table and retail cartridge have not been run. Without the file or with a table that does not
  decrypt the secure area's `encryObj` ID, loading stops in one line naming `ds/key1.bin`. DSi
  mode still refuses encrypted DS cartridges. Plain cartridges never read it. Detection is a
  layout heuristic: an image whose ARM9 segment starts in `0x4000`..`0x7FFF` and whose secure
  area does not start with `encryObj`, the destroyed marker or zeros is treated as encrypted.
- `gb/`, `gba/`, `nes/`, `snes/`, `n64/`, `vb/`, `gnw/`, `pm/`, `ds/` and `gc/` — one folder per
  machine, each with `saves/`, `states/`, `screenshots/` and `recordings/` (`keys.txt` appears
  once you change a key; `snes/` also holds `firmware/`; `games/` holds per-game overrides).
  Saves, states and screenshots are named after the ROM. `gc/ipl.bin` is your own GameCube IPL
  ROM, used when the boot-menu setting is on. `ds/` also takes optional drop-ins beside
  `key1.bin`: `firmware.bin`, `bios7.bin`, `bios9.bin` for DS mode, and `bios7i.bin`,
  `bios9i.bin` with a NAND image (`nand.bin`, `.mmc` or `.rom`) for DSi mode.

`config.toml` holds one section per machine — `[gb]`, `[gba]`, `[nes]`, `[snes]`, `[n64]`,
`[vb]`, `[gnw]`, `[pm]`, `[ds]` and `[gc]` — plus `[app]`, and every row the drawer writes
lands there. The settings the 0.5.0 machines add, plus the 64DD's key in `[n64]`:

| Section | Keys |
|---|---|
| `[n64]` | `dd_ipl` (the 64DD IPL ROM), `keys_file`, `gamepad`, `state_slot` |
| `[vb]` | `stereo` (`anaglyph`, `side-by-side`, `left`, `right`), `integer_scale`, `keys_file`, `gamepad`, `state_slot` |
| `[gnw]` | `model` (a model name or `auto`), `integer_scale`, `keys_file`, `gamepad`, `state_slot` |
| `[pm]` | `bios` (a user BIOS image; empty runs the bundled FreeBIOS), `integer_scale`, `keys_file`, `gamepad`, `state_slot` |
| `[ds]` | `layout` (`stacked`, `horizontal`, `top`, `bottom`), `mode` (`ds` or `dsi`), `save`, `firmware`, `bios7`, `bios9`, `bios7i`, `bios9i`, `nand`, `key_microphone`, `key_lid`, `channel_ch1`..`channel_ch16`, `integer_scale`, `keys_file`, `gamepad`, `state_slot` |
| `[gc]` | `boot_menu`, `cpu` (`auto`, `jit`, `interpreter`), `dsp` (`auto`, `jit`, `interpreter`), `integer_scale`, `state_slot` |

A section's own keys win over `[app]` for that machine; a per-game override in `games/` wins
over both for that file.

The **Setup** page's **Folders** rows show these paths.

## Known limits

- Super NES add-on chips: SA-1, Super FX, DSP-1/DSP-1B, CX4, S-DD1, SPC7110, ST010, OBC1 and
  MSU-1 run. DSP-n, CX4 and ST010 need your own firmware files in the `snes/firmware` folder
  of the settings folder, chosen with the **Console start-up file** setting; without them the cartridge is
  refused in one line that says so. DSP-2, DSP-3 and DSP-4 run only with their own firmware,
  which has not been tested; ST011 is not built yet ([#174](../../issues/174)); one Super FX
  cartridge still shows a black screen.
- The Game Boy Advance runs its built-in BIOS unless you point `--gba-bios` or `[gba] bios`
  at your own 16 KiB image.
- Super Game Boy sound is not confirmed by ear ([#29](../../issues/29)).
- GameCube: rewind is not offered, the boot menu needs your own IPL, memory cards are raw
  images; multi-disc titles swap discs from the **Swap disc** row under **GameCube** on the **This game** page.
  In the window it needs a graphics card with Vulkan, DirectX 12 or Metal.
- GameCube CPU: `[gc] cpu`, or the **CPU** row under **Advanced** on the **System** page, picks how
  the processor is emulated. `auto` (the default) uses the recompiler, which x86-64 builds include
  (the Windows and Linux releases are both x86-64), and the interpreter everywhere else; asking for
  `jit` where there is none says so and boots on the interpreter. The interpreter runs below full
  speed. A recompiler bug can close the whole app: set `cpu = "interpreter"` to get past one. The
  choice applies to every disc, from the next time one is opened.
- GameCube audio processor (the DSP): recompiled by default wherever the CPU is. A bug in the
  audio recompiler can close the whole app or make sound wrong: set `[gc] dsp = "interpreter"`,
  or the **Audio CPU** row next to **CPU**, to get past one.
  `cpu = "interpreter"`, or a build without the recompiler, keeps audio interpreted too.
- 64DD: writes go to a copy of the disk in the saves folder (your image is never touched), and
  rewind is not offered while a disk is in the drive.
- Nintendo DS: no wireless link. The lid is emulated as the hinge switch the ARM7 reads plus the
  hinge-open interrupt: closing it with the **Close lid** row or the **Lid** key sets the hinge
  bit, and opening it raises the interrupt, which is how a title that sleeps with the lid shut
  gets woken. Closing the lid does not put the game to sleep by itself, and a game's own sleep
  call halts only the ARM7 — picture and sound keep running. DSi mode needs the three DSi files, and
  encrypted cartridges need `ds/key1.bin`.
- Pokemon Mini: the bundled FreeBIOS boots cartridges; point `[pm] bios` at your own BIOS dump
  to use that instead.
- GameCube and Nintendo DS support is early: expect some games not to work or to show no
  picture.
- No netplay ([#62](../../issues/62), [#63](../../issues/63)). Cheats work on the Game Boy, Game
  Boy Advance, NES and Super NES only. Run-ahead works on those four and the Nintendo 64.
- RetroAchievements is offline only: no login, nothing downloaded or uploaded.
- The debugger (`F12`) answers on the Game
  Boy, Game Boy Advance, NES, Super NES, Nintendo 64 and DS; Virtual Boy, Game & Watch,
  Pokemon Mini and GameCube do not offer it.

The per-system checklists in [docs/parity/](docs/parity/) list every feature and every gap
with the issue that covers it.

## New versions

There is no update check in the app. To hear about new versions, watch the repository
(**Watch → Custom → Releases**); each version is published on the
[Releases page](../../releases).

## Building from source

Install the current stable Rust toolchain. On Debian or Ubuntu also install the build
packages (`libasound2-dev`, `libwayland-dev`, `pkg-config`). Then:

    git clone https://github.com/bigolgeek/TendyEmu
    cd TendyEmu
    cargo build --release

The binary lands in `target/release/` as `tendyemu` (`tendyemu.exe` on Windows). Run it with
a game:

    cargo run --release -- path/to/game.sfc

## Licence

Released under the [GNU General Public License, version 3 or later](LICENSE). Releases up to 0.3.0
were MIT OR Apache-2.0. The screenshots in `docs/images/` come from free homebrew and test ROMs
under their own licences; see [docs/images/CREDITS.md](docs/images/CREDITS.md).
