# Third-Party Notices

TendyEmu is licensed under GPL-3.0-or-later. Notices for third-party
Rust crates linked into the binary are generated into
`THIRD-PARTY-LICENSES.txt` by `scripts/third-party-licenses.py`.

## Vendored and ported sources

Two ported components ship in this build. Their upstream copyright lines,
commits, licence texts and file paths are recorded below.

| Component | Upstream | Licence | Upstream files | Changes |
|---|---|---|---|---|
| ares RSP reciprocal / inverse-square-root unit | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/rsp/rsp.cpp`, `ares/n64/rsp/interpreter-vpu.cpp` | Ported to Rust over `RspCore` in `crates/tendy-n64/src/rsp/lle/rcp_lut.rs`; integer-only types, ROM tables and divide normalisation only, no behavioural change |
| Sharp SM5xx MCU cores: SM5A, and the SM500 and SM510 base they build on | MAME, commit `f34f02505e32c1993c6a782b6814232cbfc74e36` | BSD-3-Clause | `src/devices/cpu/sm510/` | Translated to Rust in `crates/tendy-gnw/src/sm5a.rs` and `crates/tendy-gnw/src/sm510.rs`; the instruction tables, counter shift registers, RAM decoding and LCD latch registers are kept, and the timer-driven LCD refresh and divider become calls these cores make as they run |

The full upstream notice is reproduced at the top of
`crates/tendy-n64/src/rsp/lle/rcp_lut.rs` and in `docs/third-party/ares-ISC.txt`.
The MAME notice sits at the top of `crates/tendy-gnw/src/sm5a.rs` and
`crates/tendy-gnw/src/sm510.rs`, with the
licence text kept in `docs/third-party/mame-BSD-3-Clause.txt`.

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
