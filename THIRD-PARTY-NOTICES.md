# Third-Party Notices

TendyEmu is dual-licensed under MIT or Apache-2.0. Notices for third-party
Rust crates linked into the binary are generated into
`THIRD-PARTY-LICENSES.txt` by `scripts/third-party-licenses.py`.

## Vendored and ported sources

One ported component ships in this build. Its upstream copyright line, commit,
licence text and file paths are recorded below.

| Component | Upstream | Licence | Upstream files | Changes |
|---|---|---|---|---|
| ares RSP reciprocal / inverse-square-root unit | ares, commit `99a40a48677075c4b6b120ef69c656fe48fbed98` | ISC | `ares/n64/rsp/rsp.cpp`, `ares/n64/rsp/interpreter-vpu.cpp` | Ported to Rust over `RspCore` in `crates/tendy-n64/src/rsp/lle/rcp_lut.rs`; integer-only types, ROM tables and divide normalisation only, no behavioural change |

The full upstream notice is reproduced at the top of
`crates/tendy-n64/src/rsp/lle/rcp_lut.rs` and in `docs/third-party/ares-ISC.txt`.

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
