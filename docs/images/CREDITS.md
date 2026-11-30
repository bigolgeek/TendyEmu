# Screenshot credits

The pictures in this folder were taken in TendyEmu from free test and homebrew ROMs. No
commercial game art is used, and no ROM file is kept in this repository: each one was
downloaded from the source below, run, and captured with the emulator's own screenshot code.

| Image | Shows | Source of the ROM | Licence |
|---|---|---|---|
| `gameboy.png` | Game Boy: the `dmg-acid2` test screen | [mattcurrie/dmg-acid2](https://github.com/mattcurrie/dmg-acid2), release v1.0 | MIT, copyright (c) 2020 Matt Currie |
| `gameboy-color.png` | Game Boy Color: the `cgb-acid2` test screen | [mattcurrie/cgb-acid2](https://github.com/mattcurrie/cgb-acid2), release v1.1 | MIT, copyright (c) 2020 Matt Currie |
| `super-game-boy.png` | Super Game Boy: `dmg-acid2` inside the SGB frame | same `dmg-acid2` ROM as above | MIT, copyright (c) 2020 Matt Currie |
| `game-boy-advance.png` | Game Boy Advance: the title screen of MeteoRain | [drludos/meteorain-gba](https://github.com/drludos/meteorain-gba), GBA Jam 2021 entry | MIT, copyright (c) Dr. Ludos |
| `nes.png` | NES: the title screen of Nova the Squirrel | [NovaSquirrel/NovaTheSquirrel](https://github.com/NovaSquirrel/NovaTheSquirrel), release v1.0.6a (`nova.nes`) | GPL-3.0, copyright (c) NovaSquirrel |
| `super-nes.png` | Super NES: the title screen of Gothicvania | [donth77/snes-homebrew](https://github.com/donth77/snes-homebrew), release v1.0.0 (`gothicvania.sfc`) | MIT, copyright (c) donth77 |
| `drawer.png` | The drawer menu open over Gothicvania | the same Gothicvania ROM as above | MIT, copyright (c) donth77 |

Notes:

- The Super Game Boy frame in `super-game-boy.png` is drawn by TendyEmu's own SGB code from
  the documented 256x224 geometry; it is not Nintendo border art and holds no third-party
  asset.
- The Nova the Squirrel screenshot is a still of a GPL-3.0 game, credited here with its
  source and licence; the game itself is not distributed with TendyEmu. Its licence is at
  <https://www.gnu.org/licenses/gpl-3.0.html>.
- The test ROMs the app's own test suite fetches are listed with their licences in
  [`scripts/test-roms.txt`](../../scripts/test-roms.txt).
