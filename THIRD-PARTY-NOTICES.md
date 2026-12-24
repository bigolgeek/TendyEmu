# Third-Party Notices

TendyEmu is licensed under GPL-3.0-or-later. Notices for third-party
Rust crates linked into the binary are generated into
`THIRD-PARTY-LICENSES.txt` by `scripts/third-party-licenses.py`.

## Vendored and ported sources

Twenty-six ported components ship in this build. Their upstream copyright lines,
commits, licence texts and file paths are recorded below.

| Component | Upstream | Licence | Upstream files | Changes |
|---|---|---|---|---|
| PokeMini S1C88 CPU core | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxCPU.c`, `source/MinxCPU_XX.c`, `source/MinxCPU_CE.c`, `source/MinxCPU_CF.c`, `source/MinxCPU_SP.c`, `source/MinxCPU.h` | Ported to Rust in `crates/tendy-pm/src/cpu/`, one module per opcode page; branch, flag and cycle behaviour kept as upstream, including its documented unstable opcodes and the unimplemented `$CE $DA`/`$DB`/`$DE`/`$DF` opcodes |
| PokeMini memory map | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/Hardware.c` | Ported to Rust in `crates/tendy-pm/src/memory.rs`: the BIOS, RAM and I/O windows, the mirrored cartridge window with its power-of-two mask, and the vendor reset values for the I/O registers; reads return the register file until the devices land in their own slices |
| PokeMini save EEPROM | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxIO.c`, `source/MinxIO.h` | Ported to Rust in `crates/tendy-pm/src/eeprom.rs`: the 8 KiB save EEPROM's serial controller; its body is the app's `.eep` battery file |
| PokeMini keypad and shake sensor | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/IOMap.h`, `source/MinxIO.c`, `source/MinxIRQ.c` | Ported to Rust in `crates/tendy-pm/src/keys.rs`: the active-low pad at `$2052`, and one latched interrupt per key and for the sensor, raised on the press or shake edge only |
| PokeMini timers, clock and interrupt controller | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxTimers.c`, `source/MinxTimers.h`, `source/MinxIRQ.c` | Ported to Rust in `crates/tendy-pm/src/timers.rs` and `crates/tendy-pm/src/irq.rs`; the 8.24 down-counters, prescaler tables, 256 Hz divider, second counter and the priority-ordered interrupt scan keep upstream's arithmetic, with the host clock driving the second counter through `tick_rtc` |
| PokeMini piezo, volume and 48 kHz mix | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxAudio.c`, `source/MinxAudio.h`, `source/IOMap.h` | Ported to Rust in `crates/tendy-pm/src/audio.rs`: upstream's shipped `directpwm` engine reads Timer 3's live counters for the pulse and adds the volume byte's three settings over the pulse-area term, capped at `$7FFC` so the loudest level still fits the signed 16-bit sample; the mix runs at 48 kHz through an integer cycle accumulator. The other three engines and the piezo high-pass filter are not ported |
| PokeMini PRC and LCD controller | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxPRC.c`, `source/MinxPRC.h`, `source/MinxLCD.c`, `source/MinxLCD.h`, `source/Hardware.c` | Ported to Rust in `crates/tendy-pm/src/prc.rs` and `crates/tendy-pm/src/lcd.rs`: the 8.24 frame counter and its compose/copy/end marks, the tile map with its page composition and scroll, the 24-entry sprite table with masks and both flips, and the rate divider; the LCD's `$20FE`/`$20FF` command interface, display memory, start line and the packed 96x64 picture. The colour PRC (`source/MinxColorPRC.c`) is not ported: `.minc` cartridges are refused in v1 |
| Virtual Boy NEC V810 CPU, timer, hardware register decode, VIP display, VSU sound and Double-Grip pad | VirtualFriend, commit `c6e312a929232e21e470c607071e81d15ef4ac9d` | MIT | `virtualfriend/src/` | Ported to Rust in `crates/tendy-vb/src/v810/`, `crates/tendy-vb/src/timer.rs`, `crates/tendy-vb/src/hardware.rs`, `crates/tendy-vb/src/vip.rs`, `crates/tendy-vb/src/vsu.rs` and `crates/tendy-vb/src/pad.rs` |
| GBA e-Reader dot code (sync and alignment marks, address bars, block header, Reed-Solomon) | mGBA, commit `6a2c66e6afc999c069edd1a4dd2f22f29ff39d7b`, Copyright (c) 2013-2020 Jeffrey Pfau | MPL-2.0 | `src/gba/cart/` | Ported to Rust in `crates/tendy-gba/src/ereader/dots.rs` |
| 64DD drive and IPL ROM: ASIC registers, command set, mecha timers, RTC; the IPL's window, region and ASIC ID | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/dd/` | Ported to Rust in `crates/tendy-n64/src/dd/drive.rs` and `crates/tendy-n64/src/dd/ipl.rs` |
| ares RSP reciprocal / inverse-square-root unit | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/rsp/rsp.cpp`, `ares/n64/rsp/interpreter-vpu.cpp` | Ported to Rust over `RspCore` in `crates/tendy-n64/src/rsp/lle/rcp_lut.rs`; integer-only types, ROM tables and divide normalisation only, no behavioural change |
| Nintendo DS DMA channels: control word, transfer, address modes, start timings | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/memory/dma.cpp`, `src/core/memory/dma.h` | Ported to Rust in `crates/tendy-nds/src/dma.rs`; only immediate (mode 0) transfers run, the other start timings arm and wait for later slices |
| Sharp SM5xx MCU cores: SM5A, the SM500 and SM510 base they build on, and the SM511's melody controller | MAME, commit `f34f02505e32c1993c6a782b6814232cbfc74e36` | BSD-3-Clause | `src/devices/cpu/sm510/` | Translated to Rust in `crates/tendy-gnw/src/sm5a.rs`, `crates/tendy-gnw/src/sm510.rs` and `crates/tendy-gnw/src/sm511.rs`; the instruction tables, counter shift registers, RAM decoding, LCD latch registers and the melody controller's tone table and sequencer are kept, and the timer-driven LCD refresh and divider become calls these cores make as they run |
| Nintendo DS cartridge slot: the ROM's parallel port, the block read's ready signal and the save chip's serial bus | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/memory/cartridge.cpp`, `src/core/memory/cartridge.h` | Ported to Rust in `crates/tendy-nds/src/cart.rs`: `ROMCTRL`'s block machinery and its word-ready event, the `B7` data command and its anti-piracy wrap, and the aux-SPI command decoder for the EEPROM, FLASH and FRAM parts |
| Nintendo DS serial port: the firmware image, the touchscreen's ADC and the microphone's codec channel | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/io/spi.cpp`, `src/core/io/spi.h` | Ported to Rust in `crates/tendy-nds/src/spi.rs`: the device selection, the firmware's synthetic image and its CRCs, and the channel-mapped ADC whose calibration comes from the touchscreen and whose microphone channel the sound slice feeds with the app's level |
| Nintendo DS clock chip: the command bits, the status registers and the BCD date and time | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/io/rtc.cpp`, `src/core/io/rtc.h` | Ported to Rust in `crates/tendy-nds/src/rtc.rs`; the chip is fed UTC rather than the host's local zone, so the date a test reads does not move with the machine's timezone |
| Nintendo DS sound unit: sixteen channels in four formats, the volume divider, the pan and master mix, `SOUNDBIAS`, the two capture units and the 32.768 kHz sample clock | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/io/spu.cpp`, `src/core/io/spu.h` | Ported to Rust in `crates/tendy-nds/src/spu.rs`: the register ports and their start/restart edges, the four formats with the IMA-ADPCM step table, loop points and one-shot holding, the PSG duty and noise generators, the volume/divider/pan/master chain into `SOUNDBIAS`, and both capture units are upstream's `runSample`; not ported: the GBA's legacy FIFO channels, the hardware's high-pass filter, and upstream's separate sample thread — the machine's own clock drives the unit from `Bus::tick`, and the mix is resampled to the app's rate by the same fractional accumulator the GBA slice uses |
| Nintendo DS 2D engines, VRAM banking and display capture: BG modes 0–6, 128 OAM objects, windows, blending, master brightness, the nine VRAM banks and the `POWCNT1` panel swap | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/gpu/gpu.cpp`, `src/core/gpu/gpu_2d.cpp`, `src/core/memory/memory.cpp` | Ported to Rust in `crates/tendy-nds/src/gpu/mod.rs`, `crates/tendy-nds/src/gpu/two_d.rs` and `crates/tendy-nds/src/gpu/vram.rs`; the 3D layer, its capture source and the banks it owns are left to the next slice |
| Nintendo DS 3D geometry engine: the command FIFO and its packed commands, the four matrix stacks, vertex and polygon attributes, view-volume clipping, lighting with four lights and the specular table, and the box, position and vector tests | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/gpu/gpu_3d.cpp` | Ported to Rust in `crates/tendy-nds/src/gpu/three_d.rs`: it produces the per-frame polygon and vertex list that the rasterizer will draw; there is no rasterizer, texture sampling, fog, edge marking or toon shading yet (next slice) |
| Nintendo DS 3D software rasterizer: the scanline fill, both depth buffers, all seven texture formats and their palettes, alpha blending and test, fog, edge marking, and toon and highlight shading | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/gpu/gpu_3d_renderer.cpp`, `src/core/gpu/gpu_3d_renderer.h` | Ported to Rust in `crates/tendy-nds/src/gpu/raster.rs`; all 192 lines are drawn at frame start when the list is dirty instead of NooDS's worker threads running 48 lines ahead, and there is no high-resolution mode |
| Nintendo DS DSi AES unit: the AES-128 core, four key slots, two FIFOs, CTR and CCM modes and the normal-key derivation | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/io/` | Ported to Rust in `crates/tendy-nds/src/dsi/aes.rs` for DSi mode; no console or title key constant lives in the file |
| Nintendo DS DSi SD/MMC controller: the eMMC and SD card slot, the command engine, the 16-bit and 32-bit data FIFOs and the IRQ status | NooDS, commit `4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0` | GPL-3.0-or-later | `src/core/memory/sd_mmc.cpp` | Ported to Rust in `crates/tendy-nds/src/dsi/sd.rs`; only the 512-byte block commands a BIOS uses, and writes are accepted and dropped so the user's images are never modified |
| Nintendo DS ARM7 BIOS sound tables: sine, pitch and volume lookup values for `SWI 1Ah`, `1Bh` and `1Ch` | melonDS `freebios/`, commit `068ef39083b4983819ee4ee25c748ff4be59f049`, a standalone work under BSD-2-Clause, Copyright (c) 2013 Gilead Kutnick | BSD-2-Clause | `freebios/src/bios_common.s`, `freebios/drastic_bios_readme.txt` | Copied verbatim as data tables in `crates/tendy-nds/src/bios_tables.rs`; `crates/tendy-nds/src/bios.rs` answers the three NDS7 calls from them, with an out-of-range index answering zero instead of the neighbouring BIOS bytes |
| Nintendo DS save-chip table: one row per game code, ROM size and save type | SkyEmu, commit `e339dc73ef72f2a941c2d75b288ef90c47ecbcbf`; the file's MIT notice is copyright (c) 2016-2022 melonDS team, whose list it was adapted from | MIT | `src/nds_rom_database.h` | Vendored verbatim as data in `crates/tendy-nds/data/` (6,779 rows) and parsed at first use by `crates/tendy-nds/src/save.rs`; no code was copied |
| GameCube core: PowerPC 750CXe, GX, DSP, VI, SI, DI and the wgpu renderer | gecko, commit `7064036155fae1f067a2ead55b57820e4cbfed7f` (2026-12-11) | GPL-3.0-only | `crates/` and `submodules/` of the whole repository | Vendored whole under `crates/tendy-gc/vendor/`, outside the workspace; `tendy-gc` is the only crate that names it. Five edits, each marked `TendyEmu spike edit:` and listed in `crates/tendy-gc/vendor/README.md`: the unlicensed `solstice` IPL HLE image, its two Dolphin font blobs, `hle_rom()` and `with_ipl_hle` are deleted (Dolphin's free DSP ROM v0.4, GPL-2.0-or-later, replaces the zero placeholders); `load_image` zeroes BSS before copying sections; and the JIT counts retired instructions. Two further licences live inside the tree: `submodules/chipi-spec`, MPL-2.0 instruction tables, and that free DSP ROM. The tree's layout is also run through the workspace's rustfmt — `cargo fmt --all` formats local path dependencies — which moves 173 files' lines and no header |
| Window and input layer under macroquad | miniquad 0.4.11, commit `4f13d4a70caf6a8cbf0187a95461658e7812b566`, Copyright (c) 2019-2020 Fedor Logachev | MIT (upstream offers MIT or Apache-2.0) | the published crate | Vendored under `vendor/miniquad/`, outside the workspace. One edit, in the `WM_DROPFILES` arm of `src/native/windows.rs`, so a file dropped on a Windows window reaches the app without being read. Two strings that read as home-folder paths were also changed (the Docker example in `README.md`, the GPU-capture file path in `src/graphics/metal.rs`) |

The full upstream notices are reproduced at the top of
`crates/tendy-n64/src/rsp/lle/rcp_lut.rs`, `crates/tendy-pm/src/cpu/execute.rs`,
`crates/tendy-pm/src/memory.rs`, `crates/tendy-pm/src/eeprom.rs`, `crates/tendy-pm/src/keys.rs`,
`crates/tendy-pm/src/timers.rs`, `crates/tendy-pm/src/irq.rs`, `crates/tendy-pm/src/audio.rs`,
`crates/tendy-pm/src/prc.rs`, `crates/tendy-pm/src/lcd.rs`, `crates/tendy-nds/src/dma.rs`,
`crates/tendy-nds/src/cart.rs`, `crates/tendy-nds/src/spi.rs`, `crates/tendy-nds/src/rtc.rs`,
`crates/tendy-nds/src/spu.rs`,
`crates/tendy-nds/src/gpu/mod.rs`, `crates/tendy-nds/src/gpu/two_d.rs`,
`crates/tendy-nds/src/gpu/vram.rs`, `crates/tendy-nds/src/gpu/three_d.rs`,
`crates/tendy-nds/src/gpu/raster.rs`, `crates/tendy-nds/src/bios_tables.rs`,
`crates/tendy-nds/src/dsi/aes.rs`, `crates/tendy-nds/src/dsi/sd.rs`, and
in
`docs/third-party/ares-ISC.txt`, `docs/third-party/pokemini-GPL-3.0-or-later.txt`,
`docs/third-party/noods-GPL-3.0-or-later.txt` and `docs/third-party/melonds-BSD-2-Clause.txt`.
The MAME notice sits at the top of `crates/tendy-gnw/src/sm5a.rs`,
`crates/tendy-gnw/src/sm510.rs` and `crates/tendy-gnw/src/sm511.rs`, with the
licence text kept in `docs/third-party/mame-BSD-3-Clause.txt`.
The save table is vendored data rather than a port, so its notice stays with it in
`crates/tendy-nds/data/nds_rom_database.h` and `crates/tendy-nds/data/LICENSE`, with SkyEmu's own
licence text in `docs/third-party/skyemu-MIT.txt`.
Each ported Virtual Boy file opens with a one-line VirtualFriend credit, with the full MIT
licence text kept in `docs/third-party/virtualfriend-MIT.txt`.
The mGBA notice sits at the top of `crates/tendy-gba/src/ereader/dots.rs`, with the
licence text kept in `docs/third-party/mgba-MPL-2.0.txt`.

## Bundled firmware

The Pokemon Mini build carries a firmware image so the machine boots with no user-supplied
BIOS. It is an asset, not emulator code, and the licence script's asset gate holds it to its
SHA-256:

| Asset | Upstream | Licence | Bytes | SHA-256 |
|---|---|---|---|---|
| FreeBIOS 1.3 | PokeMini `freebios/`, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | 4,096 | `9d7d49945993fa3d085a3056ac583c970890b8c384f6c275fec77a01026e06f2` |
| FreeBIOS 1.3 graphics | PokeMini `freebios/`, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | 128 | `21c1901392b414341111ae89def15ca95f02755f8f336835ba0bb4b7fd230305` |

`crates/tendy-pm/bios/freebios.bin` is the prebuilt image the core loads by default;
`crates/tendy-pm/bios/freebios.asm` is the assembly it was built from, kept verbatim with its
own "Freeware Pokemon-Mini BIOS Ver 1.3" header. `crates/tendy-pm/bios/gfx.bin` is the graphics
blob that assembly includes with `.incbin gfx.bin` (line 1103) — it is upstream's own source
asset, checked in beside the assembly, and upstream's `freebios/makefile` only runs `pmas` over
the assembly and `bin2c` over the result; nothing generates the blob. Both files are vendored, so
the shipped image can be assembled again from what the repository holds, and the shipped image is
byte-identical to upstream's own `freebios/freebios.min` at the same commit (sha256
`9d7d49945993fa3d085a3056ac583c970890b8c384f6c275fec77a01026e06f2`). The copyright line is
PokeMini's ("PokeMini - Pokémon-Mini Emulator, Copyright (C) 2009-2015 JustBurn") and the licence
text is `docs/third-party/pokemini-GPL-3.0-or-later.txt`. A user who owns a dump of the original
Nintendo BIOS may point the BootRom setting at it instead; that dump is never committed.

### Reference licence texts

#### ISC License

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

#### MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

#### BSD 3-Clause License

Copyright (c) MAME Development Team
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
