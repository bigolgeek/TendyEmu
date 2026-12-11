# Licences

TendyEmu itself is licensed under GPL-3.0-or-later: see [`LICENSE`](../LICENSE). Releases up to
0.3.0 were dual-licensed MIT or Apache-2.0, at your option.

## Third-party census

The census is the linked set only — normal dependencies for every target, no dev or build
dependencies:

    cargo tree -e normal --target all --prefix none -p tendyemu

joined to `cargo metadata --format-version 1` on (name, version). The tree has 310 entries,
147 unique packages; 8 are first-party workspace crates and are covered by the two repository
licences above, leaving **139 third-party crates**. Every tree entry joined to its metadata
package.

| Licence (as declared) | Crates |
|---|---:|
| MIT OR Apache-2.0 | 71 |
| MIT | 26 |
| MIT/Apache-2.0 | 8 |
| Zlib OR Apache-2.0 OR MIT | 8 |
| Apache-2.0 | 4 |
| Apache-2.0 OR MIT | 4 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 2 |
| Apache-2.0/MIT | 2 |
| BSD-3-Clause OR MIT OR Apache-2.0 | 2 |
| MIT OR Apache-2.0 OR Zlib | 2 |
| MIT OR Zlib OR Apache-2.0 | 2 |
| Unlicense OR MIT | 2 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| BSD-2-Clause OR MIT OR Apache-2.0 | 1 |
| CC0-1.0 OR MIT-0 | 1 |
| ISC | 1 |
| Zlib | 1 |

Verdict: every dependency is compatible with GPL-3.0-or-later. All 139 crates declare a permissive
licence (MIT, Apache-2.0, ISC, BSD, Zlib, Unlicense, CC0 or Unicode-3.0); none declares GPL-2.0-only,
AGPL, SSPL, CDDL or EPL; no crate is missing a licence string; and no crate relies on `license-file`
without a `license` string. A GPL-3.0-or-later binary release is not blocked by a licence term.

## Reviewed exceptions

23 crates' published packages ship no `LICENSE*`, `COPYING*` or `NOTICE*` file. Each was checked
by opening its package directory in the cargo registry; all declare a permissive licence in
`Cargo.toml`. They are allow-listed, one entry per crate, in `scripts/third-party-licenses.py`;
the generated notices name the declared licence and the exception for each.

| Crate | Version | Declared licence | Verdict |
|---|---|---|---|
| block2 | 0.6.2 | MIT | cleared: permissive; no licence file in the package |
| dasp_sample | 0.11.0 | MIT OR Apache-2.0 | cleared: permissive; no licence file in the package |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | cleared: permissive; no licence file in the package |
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
| quad-rand | 0.2.3 | MIT | cleared: permissive; no licence file in the package |
| winapi-i686-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | cleared: permissive; no licence file in the package |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | cleared: permissive; no licence file in the package |

## Embedded assets

- macroquad compiles `ProggyClean.ttf` into every binary as its default font
  (`src/text.rs`, `src/ui.rs`). The font is MIT-licensed, copyright (c) 2004, 2005 Tristan
  Grimmer, but macroquad's package carries no licence file for it; the generator appends the
  font's notice after the crate notices.
- macroquad's `combobox.img` UI icon and miniquad's shader source are part of those crates and
  are covered by their MIT/Apache-2.0 licence files, which the generator reproduces.
- No other linked crate embeds a font, shader or icon in the binary; the files found under other
  crates are examples or test fixtures and are not compiled in.
- TendyEmu bundles no third-party bytes of its own. The built-in GB and GBC boot ROMs are
  hand-assembled first-party code (`crates/tendy-gb/src/boot.rs`), and the app ships no font or
  icon files.

## Vendored and ported source

One third-party source is ported into the build:

| Name | Upstream commit | Licence | Path | What changed |
|---|---|---|---|---|
| ares RSP reciprocal unit | `99a40a4` | ISC | `crates/tendy-n64/src/rsp/lle/rcp_lut.rs` | Integer-only Rust port over `RspCore`; ROM tables and divide normalisation only |

## Regenerating

    python scripts/third-party-licenses.py

writes `THIRD-PARTY-LICENSES.txt` in the repository root. The file is generated and gitignored.
The script exits non-zero on a licence GPL-3.0-or-later cannot absorb (GPL-2.0-only, AGPL, SSPL,
CDDL, EPL), a missing licence, a crate with no licence file (outside the reviewed allow-list), or a
tree entry that metadata cannot resolve.
`python scripts/third-party-licenses.py --self-test` tests the gate itself.
