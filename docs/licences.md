# Licences

TendyEmu itself is licensed under GPL-3.0-or-later: see [`LICENSE`](../LICENSE). Releases up to
0.3.0 were dual-licensed MIT or Apache-2.0, at your option.

## Third-party census

The census is the linked set only — normal dependencies for every target, no dev or build
dependencies:

    cargo tree -e normal --target all --prefix none -p tendyemu

joined to `cargo metadata --format-version 1` on (name, version). The tree has 803 entries,
341 unique packages; 22 are path crates — 15 first-party workspace crates, covered by the two
repository licences above, and the six vendored gecko crates and vendored miniquad, covered by
`docs/ports.txt` and the *Vendored and ported source* section below — leaving **319 third-party
crates**. Every tree entry
joined to its metadata package.

| Licence (as declared) | Crates |
|---|---:|
| MIT OR Apache-2.0 | 184 |
| MIT | 48 |
| MIT/Apache-2.0 | 16 |
| Zlib OR Apache-2.0 OR MIT | 11 |
| Apache-2.0 OR MIT | 10 |
| Apache-2.0 | 7 |
| Unlicense OR MIT | 5 |
| Zlib | 5 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 3 |
| Apache-2.0/MIT | 3 |
| MIT OR Apache-2.0 OR Zlib | 3 |
| 0BSD | 2 |
| BSD-2-Clause OR Apache-2.0 OR MIT | 2 |
| BSD-3-Clause | 2 |
| BSD-3-Clause OR Apache-2.0 | 2 |
| BSD-3-Clause OR MIT OR Apache-2.0 | 2 |
| MIT OR Zlib OR Apache-2.0 | 2 |
| Unlicense/MIT | 2 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| Apache-2.0 / MIT | 1 |
| BSD-2-Clause OR MIT OR Apache-2.0 | 1 |
| BSD-3-Clause AND BSD-2-Clause | 1 |
| CC0-1.0 | 1 |
| CC0-1.0 OR MIT-0 | 1 |
| ISC | 1 |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | 1 |
| Zlib OR MIT OR Apache-2.0 | 1 |

Verdict: every dependency is compatible with GPL-3.0-or-later. All 319 crates declare a permissive
licence (MIT, Apache-2.0, ISC, BSD, Zlib, 0BSD, Unlicense, CC0 or Unicode-3.0), or an `OR` choice
that includes one — `r-efi` is the only expression naming a copyleft licence (LGPL-2.1-or-later),
and MIT or Apache-2.0 is available in the same choice. None declares GPL-2.0-only, AGPL, SSPL,
CDDL or EPL; no crate is missing a licence string; and no crate relies on `license-file` without a
`license` string. A GPL-3.0-or-later binary release is not blocked by a licence term.

## Reviewed exceptions

45 crates' published packages ship no `LICENSE*`, `COPYING*` or `NOTICE*` file. Each was checked
by opening its package directory in the cargo registry; each declares its licence in `Cargo.toml`.
38 are in the default (interpreter) tree; the other seven — `dynasm`, `dynasmrt`, `iced-x86`,
`yaxpeax-arm`, `wasm-encoder`, `wasmparser`, `wasmprinter` — are linked only when the opt-in
`gc-jit` feature is on, and their rows stay reviewed for that build. They are allow-listed, one
entry per crate, in `scripts/third-party-licenses.py`; the generated notices name the declared
licence and the exception for each. `dynasm`/`dynasmrt` are MPL-2.0 (file-level copyleft, GPL
compatible) and every other row is permissive or an `OR` choice with a permissive arm.

| Crate | Version | Declared licence | Verdict |
|---|---|---|---|
| block2 | 0.6.2 | MIT | cleared: permissive; no licence file in the package |
| chapa | 0.11.0 | MIT | cleared: permissive; no licence file in the package |
| chapa-macros | 0.11.0 | MIT | cleared: permissive; no licence file in the package |
| dasp_sample | 0.11.0 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| defile-proc_macros | 0.2.1 | Zlib | cleared: permissive; no licence file in the package |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| dynasm | 5.1.0 | MPL-2.0 | cleared: MPL-2.0, file-level copyleft; no licence file in the package |
| dynasmrt | 5.1.0 | MPL-2.0 | cleared: MPL-2.0, file-level copyleft; no licence file in the package |
| gpu-descriptor | 0.3.2 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| gpu-descriptor-types | 0.2.0 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| hexf-parse | 0.2.1 | CC0-1.0 | cleared: permissive; no licence file in the package |
| iced-x86 | 1.22.0 | MIT | cleared: permissive; no licence file in the package |
| jni | 0.22.4 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| jni-macros | 0.22.4 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| jni-sys-macros | 0.4.1 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| malloc_buf | 0.0.6 | MIT | cleared: permissive; no licence file in the package |
| ndk | 0.9.0 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| ndk-context | 0.1.1 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| ndk-sys | 0.2.2 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| ndk-sys | 0.6.0+11769913 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| objc2 | 0.6.5 | MIT | cleared: permissive; no licence file in the package |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-audio-toolbox | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-avf-audio | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-core-audio | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-core-audio-types | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-encode | 4.1.0 | MIT | cleared: permissive; no licence file in the package |
| objc2-foundation | 0.3.2 | MIT | cleared: permissive; no licence file in the package |
| objc2-metal | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| objc2-quartz-core | 0.3.2 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| profiling | 1.0.18 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| quad-rand | 0.2.3 | MIT | cleared: permissive; no licence file in the package |
| r-efi | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | cleared: MIT or Apache-2.0 available; no licence file in the package |
| spirv | 0.4.0+sdk-1.4.341.0 | Apache-2.0 | cleared: permissive; no licence file in the package |
| wasm-encoder | 0.245.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| wasmparser | 0.245.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| wasmprinter | 0.245.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
| wesl | 0.3.2 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| wesl-macros | 0.3.2 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| wgsl-parse | 0.3.2 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| wgsl-types | 0.3.2 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| winapi-i686-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | cleared: permissive; no licence file in the package |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | cleared: permissive; no licence file in the package |
| yaxpeax-arm | 0.5.0 | 0BSD | cleared: permissive; no licence file in the package |

## Embedded assets

- macroquad compiles `ProggyClean.ttf` into every binary as its default font
  (`src/text.rs`, `src/ui.rs`). The font is MIT-licensed, copyright (c) 2004, 2005 Tristan
  Grimmer, but macroquad's package carries no licence file for it; the generator appends the
  font's notice after the crate notices.
- macroquad's `combobox.img` UI icon and miniquad's shader source are part of those crates and
  are covered by their MIT/Apache-2.0 licence files, which the generator reproduces.
- No other linked crate embeds a font, shader or icon in the binary; the files found under other
  crates are examples or test fixtures and are not compiled in.
- TendyEmu bundles one third-party binary blob of its own: the PokeMini FreeBIOS 1.3 image and
  its graphics blob in `crates/tendy-pm/bios/` (GPL-3.0-or-later, hashes in
  `THIRD-PARTY-NOTICES.md`). The built-in GB and GBC boot ROMs are hand-assembled first-party
  code (`crates/tendy-gb/src/boot.rs`), and the app ships no font or icon files. The GameCube
  core's vendored tree carries its own chipi-spec instruction tables (MPL-2.0) and Dolphin's
  free DSP ROM v0.4 (GPL-2.0-or-later), both covered in `THIRD-PARTY-NOTICES.md`.

## Vendored and ported source

`docs/ports.txt` is the one manifest of borrowed trees (00-foundation.md §8): one row for every
ported or vendored path, filled when the port starts. `scripts/third-party-licenses.py` reads
that manifest and turns every row into a notice in `THIRD-PARTY-LICENSES.txt`, so a port cannot
ship unattributed. The upstream licence text for a row lives at

    docs/third-party/<project>-<licence>.txt

with the project lowercased and every run of characters other than letters and digits collapsed
to one `-` (`ares 64DD | ISC` reads `docs/third-party/ares-64dd-ISC.txt`). A row without that
file fails the notice gate, so the text lands with the port, never after it.

One third-party source predates the manifest and stays a reviewed literal entry in the script
because its file carries the upstream notice verbatim instead of the §8.1 header:

| Name | Upstream commit | Licence | Path | What changed |
|---|---|---|---|---|
| ares RSP reciprocal unit | `99a40a4` | ISC | `crates/tendy-n64/src/rsp/lle/rcp_lut.rs` | Integer-only Rust port over `RspCore`; ROM tables and divide normalisation only |

M24's ports and assets, each licence verified from its upstream licence file and a spot-check of
the moving files' SPDX headers (the censuses in `docs/specs/m24/`):

| project | licence | how verified | lands with |
|---|---|---|---|
| VirtualFriend | MIT | `LICENSE` text, © 2024 Adam Gastineau; GitHub licence API; per-file notices | `tendy-vb` port |
| MAME SM5xx | BSD-3-Clause | `license:BSD-3-Clause` header in every ported device file | `tendy-gnw` port |
| PokeMini | GPL-3.0-or-later | `LICENSE` plus the "either version 3 … or later" clause in the source headers | `tendy-pm` port |
| NooDS | GPL-3.0-or-later | GitHub API `GPL-3.0`; file headers say "version 3 or later" | `tendy-nds` port |
| gecko | GPL-3.0-only | `LICENSE` is the GPLv3 text with no "or later" statement; one file keeps its GPL-2.0-or-later Dolphin header. The tree also carries MPL-2.0 instruction tables (`submodules/chipi-spec`) and Dolphin's GPL-2.0-or-later free DSP ROM v0.4, each with its own `VENDORED` row | `tendy-gc/vendor` tree |
| mGBA e-Reader | MPL-2.0 | GitHub licence API; the port keeps the file-level MPL notice | `tendy-gba` port |
| ares 64DD | ISC | upstream files read; no per-file SPDX, one notice at the module root | `tendy-n64` port |
| SkyEmu table | MIT | `LICENSE`, © 2021 Skyler Saleh; the data file carries its own melonDS-team MIT header | `tendy-nds/data` |
| FreeBIOS 1.3 | GPL-3.0-or-later | `freebios` header and repository licence | `tendy-pm` asset |
| PokeMini examples (five `.min`) | GPL-3.0-or-later | PokeMini repository licence; the README beside the ROMs names the source | `tendy-pm` assets |

No row exists before its tree lands: a ports row, its licence text and, for an asset, the file
and its SHA-256 arrive together with the port. Binaries and data that are not Rust source get an
`ASSETS` row — name, licence, licence file, path, SHA-256 — and the gate fails on a missing file,
an incompatible licence or a hash mismatch. The rendered notices gain a "Third-party assets"
section for them.

## Regenerating

    python scripts/third-party-licenses.py

writes `THIRD-PARTY-LICENSES.txt` in the repository root. The file is generated and gitignored.
The script exits non-zero on a licence GPL-3.0-or-later cannot absorb (GPL-2.0-only, AGPL, SSPL,
CDDL, EPL), a missing licence, a crate with no licence file (outside the reviewed allow-list), a
tree entry that metadata cannot resolve, a ports row whose licence file is missing, or an asset
whose file is missing, licence incompatible or SHA-256 wrong.
`python scripts/third-party-licenses.py --self-test` tests the gate itself, including that a new
`docs/ports.txt` row appears in the notices and that each asset check bites.
