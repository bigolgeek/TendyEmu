# TendyEmu

[![CI](https://github.com/bigolgeek/TendyEmu/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bigolgeek/TendyEmu/actions/workflows/ci.yml)

One emulator for the Game Boy, Game Boy Color, Super Game Boy, Game Boy Advance, NES and
Super NES. Open a game and TendyEmu reads the file's own header to pick the machine — there
is no core to choose and no plugin folder to manage.

## Screenshots

Every picture below is TendyEmu running a free test or homebrew ROM; the sources and licences
are in [docs/images/CREDITS.md](docs/images/CREDITS.md).

![Game Boy: the dmg-acid2 test ROM](docs/images/gameboy.png)
![Game Boy Color: the cgb-acid2 test ROM](docs/images/gameboy-color.png)
![Super Game Boy: dmg-acid2 with the SGB border](docs/images/super-game-boy.png)

![Game Boy Advance: MeteoRain](docs/images/game-boy-advance.png)
![NES: Nova the Squirrel](docs/images/nes.png)
![Super NES: Gothicvania](docs/images/super-nes.png)

![The drawer menu, open over a running game](docs/images/drawer.png)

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

Start TendyEmu with no game and an empty window appears. Press `Esc` or `F11` to open the
drawer, choose **Open ROM...**, and pick a file. You can also name a game on the command
line:

    tendyemu path/to/game.sfc

The last ten games stay under **Recent ROMs**. If the settings or saves of the earlier
`gb-rust` or `snes-rust` apps are found, the Emulation page offers to copy them once.

## What it opens

| Machine | Files |
|---|---|
| Game Boy, Game Boy Color, Super Game Boy | `.gb`, `.gbc`, `.sgb` |
| Game Boy Advance | `.gba`, `.agb` |
| NES | `.nes`; `.fds` and `.qd` with an FDS BIOS; `.nsf` for music |
| Super NES | `.sfc`, `.smc`, `.swc`, `.fig` |

`.zip` and `.7z` archives open too: TendyEmu takes the first ROM it finds inside. The system
comes from the file's header, not its name, so a misnamed file still opens as what it really
is; the status bar says so.

## Controls

Each system keeps the layout its own app used. The drawer's **Input** page rebinds a
button; the change is written to that system's `keys.txt`, and **Load keys file...** reads
one back.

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

The window keys work everywhere:

| Key | What it does |
|---|---|
| `Esc`, `F11` | open and close the drawer |
| arrow keys, `Enter` | move around the drawer and open a row; the mouse works too |
| `P` | pause and resume |
| `R` | reset the game |
| `M` | mute the sound |
| `F1` | show and hide the status bar |
| `F2`, `F3` | speed the game up, slow it down |
| `[`, `]` | step the speed down and up |
| `Tab` | fast-forward while held |
| `F5`, `F7` | save and load the selected state |
| `F8` | hold to rewind |
| `F6` | take a screenshot |

## Where your files live

Settings, saves, states and screenshots go in one folder per user:

| System | Folder |
|---|---|
| Windows | `%APPDATA%\tendyemu` |
| Linux | `$XDG_CONFIG_HOME/tendyemu`, or `~/.config/tendyemu` when that is unset |

Inside it:

- `config.toml` — the settings, written by the app.
- `recents.txt` — the Recent ROMs list.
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
- `gb/`, `gba/`, `nes/`, `snes/` — one folder per machine, each with `saves/`, `states/`,
  `screenshots/` and `recordings/` (`keys.txt` appears once you change a key, and `snes/`
  also holds `firmware/`). Saves, states and screenshots are named after the ROM.

The drawer's **Emulation > FOLDERS** page shows these paths for the running game.

## Known limits in 0.3.0

- Super NES add-on chips: SA-1, Super FX, DSP-1/DSP-1B, CX4, S-DD1, SPC7110, ST010, OBC1 and
  MSU-1 run. DSP-n, CX4 and ST010 need your own firmware files in the `snes/firmware` folder
  of the settings folder, chosen with the **Firmware** setting; without them the cartridge is
  refused in one line that says so. DSP-2, DSP-3 and DSP-4 run only with their own firmware,
  which has not been tested; ST011 is not built yet ([#174](../../issues/174)); one Super FX
  cartridge still shows a black screen.
- The Game Boy Advance runs its built-in BIOS; a real BIOS image is not used yet
  ([#120](../../issues/120)).
- Super Game Boy sound is not confirmed by ear ([#29](../../issues/29)).
- No netplay ([#62](../../issues/62), [#63](../../issues/63)), no cheats
  ([#47](../../issues/47), [#99](../../issues/99)) and no debugger or memory viewer
  ([#48](../../issues/48)).

The per-system checklists in [docs/parity/](docs/parity/) list every feature and every gap
with the issue that covers it.

## New versions

There is no update check in the app. To hear about new versions, watch the repository
(**Watch → Custom → Releases**); each version is published on the
[Releases page](../../releases).

## Building from source

Install a recent stable Rust toolchain (the crates use edition 2024; 1.85 is the oldest that
accepts it), then:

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
