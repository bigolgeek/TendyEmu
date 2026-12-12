# Third-Party Notices

TendyEmu is licensed under GPL-3.0-or-later. Notices for third-party
Rust crates linked into the binary are generated into
`THIRD-PARTY-LICENSES.txt` by `scripts/third-party-licenses.py`.

## Vendored and ported sources

Two ported components ship in this build. Their upstream copyright lines, commits,
licence texts and file paths are recorded below.

| Component | Upstream | Licence | Upstream files | Changes |
|---|---|---|---|---|
| PokeMini S1C88 CPU core | PokeMini, commit `ac59d1a627b5d4bebf83126a7141259668e5fb09` | GPL-3.0-or-later | `source/MinxCPU.c`, `source/MinxCPU_XX.c`, `source/MinxCPU_CE.c`, `source/MinxCPU_CF.c`, `source/MinxCPU_SP.c`, `source/MinxCPU.h` | Ported to Rust in `crates/tendy-pm/src/cpu/`, one module per opcode page; branch, flag and cycle behaviour kept as upstream, including its documented unstable opcodes and the unimplemented `$CE $CE` page |
| ares RSP reciprocal / inverse-square-root unit | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/rsp/rsp.cpp`, `ares/n64/rsp/interpreter-vpu.cpp` | Ported to Rust over `RspCore` in `crates/tendy-n64/src/rsp/lle/rcp_lut.rs`; integer-only types, ROM tables and divide normalisation only, no behavioural change |

The full upstream notices are reproduced at the top of
`crates/tendy-n64/src/rsp/lle/rcp_lut.rs` and `crates/tendy-pm/src/cpu/execute.rs`,
and in `docs/third-party/ares-ISC.txt` and `docs/third-party/pokemini-GPL-3.0-or-later.txt`.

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
