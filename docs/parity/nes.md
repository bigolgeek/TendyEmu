# NES parity checklist

What a user can do in the old NES app, one row per feature, and whether TendyEmu offers it
today. This is the SPEC §6 parity walk for the NES core: features that lived only in the old
app stay unbuilt until a later issue, one issue per feature, and the gaps below are that
work list.

How to read a row: **yes** means reachable in TendyEmu today and the note says where; **gap**
means not reachable. Where a yes row is backticked, `tests/nes_parity.rs` opens the drawer,
reads the row or presses the key, so the note cannot drift from the code. `file:nes` and
`file:nsf` mean the loader opens that kind of image.

The old app is the reference for the left column; its README, menu and flags were walked in
full, including the settings that only appeared in its config file.

## Opening and the shell

| Feature | TendyEmu | Note |
|---|---|---|
| Open a ROM from the file dialog | yes | `Main menu > Open game...` |
| Recent ROMs, newest first | yes | `Main menu > Recent games`; the old digit keys are not bound |
| Drawer menu, mouse and keyboard | yes | `Esc`, `F11`; the old F11 binding is back |
| Quit | yes | `Main menu > Quit`; the old Esc quit key opens the drawer now |
| Archives: a .zip or .7z runs its first ROM | yes | `Main menu > Open game...`; the detector extracts the entry and the archive stays in recents |
| UNIF board images | yes | `Main menu > Open game...`; the loader asks the UNIF reader first, so the MAPR board that names a mapper this core builds runs (`test:crates/tendy-nes/tests/it/machine.rs::a_unif_image_opens_and_runs_its_named_board`) — #102 |
| A ROM path on the command line | yes | `Main menu > Open game...`; the first argument takes the same open path |
| A refused ROM keeps the running game and shows the core's reason | yes | `Esc` dismisses the refusal screen |

## This game page

| Feature | TendyEmu | Note |
|---|---|---|
| Pause and resume | yes | `P`, `This game > Pause` |
| Reset | yes | `This game > Reset`, `R` |
| Step one frame while paused | gap | the old backtick step key is not bound — #103 |
| Save state | yes | `F5`, `This game > Save state` |
| Load state | yes | `F7`, `This game > Load state` |
| Screenshot to a PNG | yes | `Video > Take screenshot` and `F6` write the PNG and name it |
| Rewind, hold to step back | yes | `F8`, `This game > Rewind (hold F8 or Backspace)` |
| Record the audio to a WAV | yes | `This game > Record`, `This game > Start recording`; pick WAV in the mode row, the old F12 key is not bound |

## Video

| Feature | TendyEmu | Note |
|---|---|---|
| Scale | yes | `Video > Scale` |
| Fullscreen | yes | `Video > Fullscreen` |
| Aspect: square pixels or 4:3 | yes | `Video > Aspect` |
| Integer scale | yes | `Video > Sharp pixels (whole sizes only)` |
| Crop top, bottom and side | yes | `Video > Hide top edge`, `Video > Hide bottom edge`, `Video > Hide side edges`; the window follows the smaller picture and a hidden row still runs (`test:crates/tendy-nes/tests/it/machine.rs::cropping_the_overscan_hides_pixels_and_changes_no_emulated_state`) — #104 |
| Palette: built-in, generated NTSC, or a .pal file | yes | `Video > Palette`; a step swaps the built-in and generated tables and Activate opens a .pal file — #105 |
| NTSC composite filter | gap | no filter row — #50 |
| Sprite limit switch, display only | yes | `Video > Sprite limit`; the row draws the sprites past the eighth and moves no emulated state (`test:crates/tendy-nes/tests/it/ppu_sprites.rs::switching_the_sprite_limit_off_drops_the_kept_sprites_and_their_draw`) — #105 |
| TV system: Auto, NTSC, PAL or Dendy | yes | `Video > Region`; Auto reads NES 2.0 byte 12, and a pick retimes an iNES 1.0 image, whose header cannot name a timing (`test:tests/nes_parity.rs::a_region_choice_retimes_an_ines_1_image`) — #138 |
| Status bar on or off | yes | `System > Status bar`, and the key `F1` flips the same setting |
| CRT filter and its five detail rows | gap | no filter, scanline, mask, curvature or glow row — #50 |
| Pipeline shaders | gap | no shader support — #50 |

## Audio

| Feature | TendyEmu | Note |
|---|---|---|
| Mute | yes | the Audio > Mute row and the key `M`, remembered; the status bar shows MUTE |
| Per-channel gains, six channels | gap | no mixer rows — #106 |
| Per-channel pans, six channels | gap | no stereo placement — #106 |
| Three-band equaliser | gap | no EQ — #106 |
| Silence the ultrasonic triangle | gap | no fix row — #107 |
| Reduce the DMC pop | gap | no fix row — #107 |
| Sync: audio clock or video refresh | gap | the app paces on the wall clock only — #107 |

## Input

| Feature | TendyEmu | Note |
|---|---|---|
| Keyboard layout on the console pad | yes | `Input > A`; arrows, X A, Z B, Enter Start, Right Shift Select |
| Rebind a button from the drawer | yes | `Input > A`, `Input > Load keys file...` |
| A keys file per system | yes | `Input > Load keys file...` |
| Go back to the built-in key table | yes | `Input > Reset keys` (asks once) |
| Gamepad on player 1 | yes | `gamepad`; XInput pad 1 merges onto the keyboard's pad |
| Gamepad on player 2 | gap | a second XInput pad is not read; ports 2 to 4 are not built — #108 |
| Rebind a pad button from a keys file | gap | the pad layout is fixed; only keys are rebindable — #108 |
| Player 2 on the keyboard | gap | one keyboard layout only — #108 |
| Four Score, players 3 and 4 | gap | no adapter and no ports 2 to 4 — #108 |
| Auto-fire A and B on two keys | gap | no turbo — #108 |
| Zapper light gun | gap | no device selection — #109 |
| Paddle | gap | no device selection — #109 |
| Power Pad | gap | no device selection — #109 |
| Family BASIC keyboard | gap | no expansion-port device — #109 |

## System

| Feature | TendyEmu | Note |
|---|---|---|
| Speed: 1x, 2x, 3x, 4x | yes | `F2`, `F3` |
| Speeds 0.25x and 0.5x, and the bracket keys | yes | `System > Speed`, `[`, `]` |
| Fast-forward while held | yes | `Tab` |
| Rewind window in seconds | yes | `System > Rewind`; choices 0, 5, 10, 30 and 60 seconds against the old 0 to 3600 |
| Run-ahead, 0 to 4 frames | gap | no speculative frames — #49 |
| Session history and the scrub bar | gap | no input log, keyframes or `H` bar — #110 |
| RAM init at power-on | yes | `System > Start-up RAM`; zero, ones or the seed's random fill, an app choice because the hardware's RAM is undefined at power-up (`test:tests/nes_power_on.rs::ram_init_fills_the_work_ram`) — #111 |
| Power-on alignment | yes | `System > Power-on alignment`; the PPU dot phase the console starts on, fixed 0 to 3 or the seed's draw (`test:tests/nes_power_on.rs::power_on_alignment_offsets_the_ppu_phase`) — #111 |
| Reset alignment | yes | `System > Reset alignment`; the phase the reset button lands on, drawn fresh per press from the seed when set to random (`test:tests/nes_power_on.rs::reset_alignment_moves_the_ppu_phase_when_the_button_is_pressed`) — #111 |
| Random mapper and seed | yes | `System > Random mapper bank` and `System > Power-on seed`; the seed picks the PRG bank at the reset vector and repeats it (`test:tests/nes_power_on.rs::random_mapper_banks_by_seed`) — #111 |
| Overclock lines | yes | `System > Overclock lines`; idle post-render lines added to the frame at open (`test:tests/nes_power_on.rs::overclock_lines_lengthen_every_frame`) — #111 |
| Hardware quirks and console presets | gap | no preset picker and no quirk rows: no public document defines a console quirk set or a preset, so none is invented; the settings key quirks still applies the single named quirks the core already defines — #111 |
| Vs. System arcade boards | gap | the core boots a Vs. cartridge but the coin and service keys and the DIP switch setting are missing — #112 |

## Tools and overlays

| Feature | TendyEmu | Note |
|---|---|---|
| Input overlay | gap | no overlay — #113 |
| APU viewer | gap | no channel panel — #113 |
| PPU viewer | gap | no pattern, palette or OAM viewer — #113 |
| Memory viewer | gap | no viewer — #48 |
| Hide the background or the sprites | gap | no layer keys — #113 |
| Trace log with symbols | gap | no instruction log — #48 |
| Code/data log | gap | no CDL output — #114 |
| RAM watch | gap | no watch list — #48 |
| Lag log | gap | no per-frame lag CSV — #114 |
| Cycle profiler | gap | no profiler — #114 |

## Movies, TAS and cheats

| Feature | TendyEmu | Note |
|---|---|---|
| Record and play FM2 movies | gap | no recorder or player — #51 |
| Import a BizHawk .bk2 | gap | no movie import — #51 |
| TAS editor model | gap | the old app kept the model unwired, so nothing was reachable there either — #60 |
| Game Genie codes at launch | yes | `This game > Reload codes` installs a game's switched-on codes when it opens and on reset |
| Cheats folder of RetroArch lists | yes | `This game > Reload codes` reads the game's .cht list and keeps each switch in .enabled beside it |
| RetroAchievements | gap | the old app had the offline engine only and never wired it to a frame, so nothing was reachable there either — #52 |
| HD packs | gap | no replacement tiles — #115 |

## Files, disks and recording

| Feature | TendyEmu | Note |
|---|---|---|
| Battery save in the game's folder | yes | `Main menu > Open game...`; written while playing and on quit, adopted from beside the ROM |
| AVI recording with sound | yes | `This game > Start AVI recording` |
| FDS games: BIOS choice and loading | yes | `System > Console start-up file`; a .fds, a .qd, or a zip holding one opens on side A, and a disk with no BIOS refuses in one line that names the row. A disksys.rom beside the image is used when the row is empty |
| FDS side swap | yes | `test:tests/fds.rs::the_side_row_names_the_side_in_the_drive_and_swaps_it`; the Disk row on the This game page names the side in the drive and the F9 key swaps it |
| IPS and BPS soft patches | yes | `patch:ips`, `test:crates/tendy-detect/tests/patch.rs::bps_applies` |
| NSF playback | yes | `file:nsf`; bare or inside an archive |
| NSF title screen, song list and starting song flag | yes | `test:tests/nsf.rs::the_title_screen_names_the_tune_its_composer_and_the_song`; the This game page's music rows name the tune and the song, Up and Down walk the list, and the --song flag names the starting song |
| Display, audio and power-on command-line flags | gap | `--scale`, `--fullscreen` and `--no-audio` are read; the crop, aspect, palette, NTSC, CRT, sprite-limit and power-on flags are not — #101 |

A note on what is not a gap: archive support, battery saves and the AVI writer are shared
shell work from earlier issues, not NES-specific code. Per-game display settings are an
addition TendyEmu has and the old app did not.
