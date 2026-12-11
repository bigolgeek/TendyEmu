# 04. Borrowing and licence

> Superseded in part 2026-12-11: TendyEmu is now GPL-3.0-or-later (docs/DECISIONS.md).

**Status:** spec, v1 · **Depends on:** nothing · **Decides:** D1 · **Informs:** D3, D4.

What may be copied into this repo, from where, under what notice. A licence mistake is not fixable
after a release.

## 1. The census

| project | systems | licence (verified) | how verified | borrowable into MIT/Apache? |
|---|---|---|---|---|
| ares | N64 (+ older), C++ | ISC | `LICENSE`: "permission to use, copy, modify, and/or distribute … provided that the above copyright notice … appear in all copies" | **yes**, notice kept per ported file |
| parallel-rdp | N64 RDP, C++/Vulkan | MIT | `LICENSE`, © 2020 Themaister; 188★ | **yes** |
| Dolphin | GC + Wii, C++ | GPL-2.0-or-later (aggregate GPL-3) | `COPYING` text | **no** |
| mupen64plus-core | N64, C | GPL-2.0+ | `LICENSES` | **no** |
| gopher64 | N64, Rust, HLE, playable | GPL-3.0 | `LICENSE` | **no** |
| gecko | GC/Wii, Rust | GPL-3.0 | GitHub metadata; 436★ | **no** |
| lazuli | GC, Rust | none detected by GitHub | GitHub metadata; 277★ | **no** (all rights reserved) |
| rustcube | GC, Rust | Apache-2.0 | GitHub metadata; 44★, WIP | yes on paper, but a toy |
| r64emu | N64, Rust | GPL-3.0 | metadata; 177★ | no |
| r64 | N64, Rust | MIT | metadata; 21★ | yes on paper, toy |
| rustendo64 | N64, Rust | Apache-2.0 | metadata; 649★, teaching | yes on paper, toy |
| WillKirkmanM/N64 | N64, Rust | GPL-3.0 | metadata; 7★ | no |
| RustyN64 | N64, Rust | Apache-2.0 | metadata; 3★ | unproven |
| n64-systemtest | N64 test ROMs | MIT | metadata; 90★ | **test use, yes** |
| PeterLemon/N64 | N64 bare-metal ROMs | Unlicense | metadata | **test use, yes** |

**The decisive fact:** no permissively licensed GameCube core exists. Dolphin (GPL) is the only
complete one; the Rust GC projects are GPL or unlicensed toys. GameCube in an MIT/Apache binary is
therefore a licence change or a from-documentation build.

Sizes, from GitHub tree metadata (bytes ÷ 35 for lines, estimates); the basis is stated per row:

| codebase | measure |
|---|---|
| TendyEmu today | **182,381 lines** of Rust, counted directly |
| ares `ares/n64/` | all files today: 345 files, 10,009,469 bytes, of which 190 files / 9,045,396 bytes are a vendored parallel-rdp and Vulkan headers; ares' own N64 code ≈ 964 KB ≈ **27,000 lines** |
| Dolphin `Source/Core` | C++ sources and headers only: 2,060 files, 15,125,183 bytes ≈ **430,000 lines** (all files: 2,157 / 15,491,078) |
| gopher64 | Rust sources only: 63 files, 905,142 bytes ≈ **26,000 lines**, a playable HLE N64 core (all files: 164 / 8,341,796) |

At ≈27,000 lines an N64 core is still one GBA-sized piece of work — tendy-gba is 25,881 lines — not
an order of magnitude more. A GC core is larger than the whole of TendyEmu today, twice over.

## 2. Three verbs, three obligations

| verb | means | obligation |
|---|---|---|
| **vendor** | copy a dependency's source as a unit | keep its licence file and every file's copyright header; add a `VENDORED` row to `docs/licences.md`; ship the notice; record the upstream commit |
| **port** | rewrite behaviour in our code, reading a permissive source | keep the notice per file; record source and commit; add one path-keyed `PROVENANCE_ALLOWED` entry; never call the result independent |
| **do not read** | the licence forbids reuse here | do not open it while writing our code; "we only looked" cannot be verified and is not an argument |

The third obligation already has a gate: `app/tendyemu/tests/scrub.rs` fails when a comment claims
behaviour follows another emulator's code, with a path-keyed allow-list (`PROVENANCE_ALLOWED`,
seven entries for four files). A ported file needs one entry keyed to its path, not a wording
change and not a name on a global safe list; the gate stays strict everywhere else.

## 3. Case by case

### 3.1 ares (ISC) — the N64 source

- Check **each file's SPDX header** before porting; a repo-level licence does not override a file
  that says otherwise, and not every file in a repository carries the repo licence.
- Take the N64 core's structure and behaviour into `crates/tendy-n64` as a port, keeping the ISC
  notice and the upstream copyright line in every ported file.
- Do not take its UI, its other consoles or its build system.
- Record the upstream commit in `THIRD-PARTY-NOTICES.md`.

### 3.2 parallel-rdp (MIT) — optional GPU renderer

- Keep the file headers and add the MIT notice; vendor only if D3 moves to GPU.
- It buys a complete, fast Vulkan RDP; it costs a C++ dependency, a build script, a Vulkan surface
  macroquad does not expose, and a command bridge. One M slice for build and surface, one L for the
  bridge.
- Not in v1; revisit if the software RDP misses its 8 ms budget.

### 3.3 GPL sources — Dolphin, gopher64, mupen64plus, gecko

- Under D1 = A: **do not read** while writing code. Not for ideas, not to check one opcode. The
  rule is docs + test ROMs + permissive code only.
- Under D1 = B: they become vendored dependencies with full GPL notices, and the app licence
  changes (§5).
- Never: a GPL crate in `Cargo.toml` under MIT/Apache, or a copied function with the notice removed.

### 3.4 Test data

| item | licence | use |
|---|---|---|
| n64-systemtest | MIT | fetched by the test-ROM script; not committed |
| PeterLemon/N64 | Unlicense | fetched; not committed |
| SaveTest-N64 | check first; treat as all rights reserved until verified | save-size reference only |
| YAGCD | free document | facts paraphrased, cited |
| n64brew | CC BY-SA 4.0 | facts paraphrased; sentences not copied |
| WiiBrew | wiki text, licence per its footer | facts paraphrased; sentences not copied |

Facts are not copyrightable; sentences are. Every table in `02` and `03` takes facts and cites the
page, so share-alike creates no obligation on our text. A verbatim wiki sentence must carry CC BY-SA
attribution.

## 4. What the repo gains

1. **`docs/licences.md`** gets a *Vendored and ported source* section: name, upstream commit,
   licence, path, what changed. The 139-crate table is unchanged.
2. **`THIRD-PARTY-NOTICES.md`** at the root: full ISC and MIT texts, upstream copyright lines, and
   a pointer to per-file headers. Shipped next to the binary.
3. **`scripts/third-party-licenses.py`** gains a `VENDORED` list; the copyleft scan runs over it,
   and a copyleft vendored component fails. The missing-licence allow-list does not grow: a
   vendored component must have a licence file.
4. **`app/tendyemu/tests/scrub.rs`** gains the new program names in its `EMULATORS` list —
   Dolphin, gopher64, mupen64plus, gecko, lazuli, rustcube; ares is already there — because the gate
   cannot catch a claim about a name it does not know. It also gains one `PROVENANCE_ALLOWED` entry
   per ported file, keyed by path, with a fragment naming the notice. No emulator name moves into a
   global safe list, and the gate's self-tests keep proving a planted claim still fails.
5. **`Cargo.toml`** keeps `license = "MIT OR Apache-2.0"` under route A; nothing in the workspace
   changes it.

All five cost one S slice in F1, plus one row per ported file as it lands.

## 5. Route B, priced

| item | cost |
|---|---|
| app licence | GPL-3.0-or-later; `SPEC.md` §6 and the README change; the four existing cores stay MIT/Apache at their last such commit, which is compatible |
| vendored N64 | gopher64, GPL-3.0, ≈26,000 lines; a complete HLE core, so N64 work shrinks |
| vendored GC | Dolphin `Source/Core`, 430,000 lines, GPL-2.0-or-later under aggregate GPL-3; C++ and CMake enter the build |
| build | MSVC or clang on Windows, a CMake step, a much longer CI; `cargo build` simplicity is lost |
| distribution | source offered to every binary recipient; "one binary, no accounts, no network" survives, "embed it anywhere" does not |
| provenance | the allow-list grows to vendored GPL files; the repo can no longer claim every line is ours or permissive |

The 139 permissive crates remain fine under GPL-3; the obligations around them change, not their
compatibility. What Route B buys is a complete GC and Wii core and a complete N64 core on day one.
That is a real product win, and a different product.

## 6. Stays forbidden

- Reading GPL source while writing MIT/Apache code here.
- Shipping an IPL, boot ROM, BIOS or game image, in the repo, a test or a release.
- Copying a container reader (RVZ, WIA, CISO) from a GPL project.
- Adding a GPL crate to `Cargo.toml` under the current licence.
- Calling a port "clean-room" after its source was read; the honest label is "port of ares, ISC",
  and the notice says so.
- Removing or shortening an upstream copyright header to make a file look first-party.

## 7. Recommendation

**D1 = A.** Keep `MIT OR Apache-2.0`; port ares for N64 with its ISC notice; vendor parallel-rdp
only if the software RDP misses its budget; leave GameCube unbuilt unless G1's measured spike
convinces the owner. Dolphin is excellent software; the issue is that this project's public promise
is a small, auditable, permissively licensed binary, and 430,000 GPL lines would replace that
promise with another. The owner decides, which is why it is D1.

## Open questions

- **Is a ported ares file vendored source or first-party with a notice?** Recommended: vendored, one
  section, so the census never pretends a port is a crate.
- **Generate `THIRD-PARTY-NOTICES.md` or hand-write it?** Recommended: hand-write for the few
  vendored components; generate only the crate list.
- **Is CC BY-SA text ever quoted?** Recommended: no; paraphrase and cite.
- **Do the 23 allow-listed crates need review if D1 = B?** Recommended: yes, once; they stay
  compatible, but the obligations around them change.
