# SNES specs (v2)

Sixteen design specs for the SNES backlog. They were written for snes-rust and are carried here,
unchanged in substance, before that repository was archived, so that the design stays public and
the links to it do not rot. They describe work to be done, not what TendyEmu does today: each one
names the TendyEmu issue that builds it.

Each file opens with a note on how its module names map onto this repository. The specs keep
snes-rust's `SPEC.md` and `docs/DESIGN.md` section numbers and its sibling-repo citations; those
are that repository's documents, not this one's.

| spec | TendyEmu issue | scope |
|---|---|---|
| [01. DSP-1 family](01-dsp1.md) | [#37](https://github.com/bigolgeek/TendyEmu/issues/37) | NEC uPD77C25 coprocessors (DSP-1/1B/2/3/4) and the shared coprocessor plumbing |
| [02. SA-1](02-sa1.md) | [#38](https://github.com/bigolgeek/TendyEmu/issues/38) | the second 65C816 in the cartridge, its memory mapper and the Super MMC |
| [03. SuperFX](03-superfx.md) | [#39](https://github.com/bigolgeek/TendyEmu/issues/39) | GSU-1 and GSU-2, the cartridge's RISC CPU, and Game Pak RAM |
| [04. S-DD1](04-sdd1.md) | [#40](https://github.com/bigolgeek/TendyEmu/issues/40) | the S-DD1 data decompressor in the DMA path |
| [05. CX4](05-cx4.md) | [#41](https://github.com/bigolgeek/TendyEmu/issues/41) | Capcom's CX4 (Hitachi HG51B-family) maths coprocessor |
| [06. ST010](06-st010.md) | [#42](https://github.com/bigolgeek/TendyEmu/issues/42) | the Seta ST010, a uPD77C25 variant with battery-backed chip RAM |
| [07. OBC1](07-obc1.md) | [#43](https://github.com/bigolgeek/TendyEmu/issues/43) | the OBC1 sprite-attribute controller in battery RAM |
| [08. Super Game Boy](08-sgb.md) | [#126](https://github.com/bigolgeek/TendyEmu/issues/126) | SGB on the SNES: the ICD2 bridge and a hosted Game Boy core |
| [09. Interlace and PAL](09-interlace-pal.md) | [#68](https://github.com/bigolgeek/TendyEmu/issues/68) | interlace, the 512-wide picture, overscan and PAL/50 Hz timing |
| [10. Controller ports](10-peripherals.md) | [#127](https://github.com/bigolgeek/TendyEmu/issues/127) | the second pad, the multitap, the mouse and the Super Scope |
| [11. Rewind](11-rewind.md) | [#128](https://github.com/bigolgeek/TendyEmu/issues/128) | hold a key and walk the game back, from a ring of states |
| [12. Cheats](12-cheats.md) | [#47](https://github.com/bigolgeek/TendyEmu/issues/47) | Game Genie and Pro Action Replay codes |
| [13. TAS](13-tas.md) | [#51](https://github.com/bigolgeek/TendyEmu/issues/51) | input movies: playback, recording and rerecording |
| [14. Debugger](14-debugger.md) | [#48](https://github.com/bigolgeek/TendyEmu/issues/48) | the memory viewer and debugger panel |
| [15. MSU-1](15-msu1.md) | [#45](https://github.com/bigolgeek/TendyEmu/issues/45) | MSU-1 audio |
| [16. Video options](16-video-options.md) | [#50](https://github.com/bigolgeek/TendyEmu/issues/50) | CRT shader, run-ahead, WAV/AVI recording |

Rewind (11) is already built in part: `app/tendyemu/src/rewind.rs` holds the ring the spec
describes, and the spec's remaining items are its own to settle.
