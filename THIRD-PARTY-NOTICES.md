# Third-Party Notices

TendyEmu is licensed under GPL-3.0-or-later. Notices for third-party
Rust crates linked into the binary are generated into
`THIRD-PARTY-LICENSES.txt` by `scripts/third-party-licenses.py`.

## Vendored and ported sources

Six ported components ship in this build. Their upstream copyright lines,
commits, licence texts and file paths are recorded below.

| Component | Upstream | Licence | Upstream files | Changes |
|---|---|---|---|---|
| PokeMini S1C88 CPU core | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxCPU.c`, `source/MinxCPU_XX.c`, `source/MinxCPU_CE.c`, `source/MinxCPU_CF.c`, `source/MinxCPU_SP.c`, `source/MinxCPU.h` | Ported to Rust in `crates/tendy-pm/src/cpu/`, one module per opcode page; branch, flag and cycle behaviour kept as upstream, including its documented unstable opcodes and the unimplemented `$CE $CE` page |
| Virtual Boy NEC V810 CPU, timer and hardware register decode | VirtualFriend, commit `c6e312a929232e21e470c607071e81d15ef4ac9d` | MIT | `virtualfriend/src/` | Ported to Rust in `crates/tendy-vb/src/v810/`, `crates/tendy-vb/src/timer.rs` and `crates/tendy-vb/src/hardware.rs` |
| GBA e-Reader dot code (sync and alignment marks, address bars, block header, Reed-Solomon) | mGBA, commit `6a2c66e6afc999c069edd1a4dd2f22f29ff39d7b`, Copyright (c) 2013-2020 Jeffrey Pfau | MPL-2.0 | `src/gba/cart/` | Ported to Rust in `crates/tendy-gba/src/ereader/dots.rs` |
| 64DD drive and IPL ROM: ASIC registers, command set, mecha timers, RTC; the IPL's window, region and ASIC ID | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/dd/` | Ported to Rust in `crates/tendy-n64/src/dd/drive.rs` and `crates/tendy-n64/src/dd/ipl.rs` |
| ares RSP reciprocal / inverse-square-root unit | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/rsp/rsp.cpp`, `ares/n64/rsp/interpreter-vpu.cpp` | Ported to Rust over `RspCore` in `crates/tendy-n64/src/rsp/lle/rcp_lut.rs`; integer-only types, ROM tables and divide normalisation only, no behavioural change |
| Sharp SM5xx MCU cores: SM5A, and the SM500 and SM510 base they build on | MAME, commit `f34f02505e32c1993c6a782b6814232cbfc74e36` | BSD-3-Clause | `src/devices/cpu/sm510/` | Translated to Rust in `crates/tendy-gnw/src/sm5a.rs`; the instruction table, counter shift register, RAM decoding and LCD latch registers are kept, and the timer-driven LCD refresh and divider become calls this core makes as it runs |

The full upstream notices are reproduced at the top of
`crates/tendy-n64/src/rsp/lle/rcp_lut.rs` and `crates/tendy-pm/src/cpu/execute.rs`,
and in `docs/third-party/ares-ISC.txt` and `docs/third-party/pokemini-GPL-3.0-or-later.txt`.
The MAME notice sits at the top of `crates/tendy-gnw/src/sm5a.rs`, with the
licence text kept in `docs/third-party/mame-BSD-3-Clause.txt`.
The VirtualFriend notice sits at the top of each ported Virtual Boy file, with the
licence text kept in `docs/third-party/virtualfriend-MIT.txt`.
The mGBA notice sits at the top of `crates/tendy-gba/src/ereader/dots.rs`, with the
licence text kept in `docs/third-party/mgba-MPL-2.0.txt`.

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
