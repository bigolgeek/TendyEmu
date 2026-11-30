# REVIEW — Nintendo 64 and GameCube spec set

Reviewed: `docs/specs/n64-gc/` at commit `86b433c` (branch `spec/n64-gc`).
Method: every licence row against `gh api` and the licence file text; every byte count against the
GitHub trees API; every contract claim against the repo sources; every hardware number against
n64brew.dev, YAGCD, WiiBrew, Nintendo's own spec page and Dolphin's source. Public corpora saved
out of the repo; nothing here cites a private path.

## 1. Verdict table

| file | verdict | one line why |
|---|---|---|
| README.md | PASS WITH NOTES | The census, the 182,381 figure and all decisions check out; it repeats 04's wrong "≈17,000 lines" and its F slices have no named test. |
| 01-foundation.md | PASS WITH NOTES | The contract table, gap table, capabilities, container and SPEC amendment all verify; two arithmetic/phrasing slips ("four times the largest state"; guard refusals shown before D5 schedules them). |
| 02-nintendo-64.md | FAIL | One central sentence is wrong: the header's first word is not "the initial PI BSD DOM1 register value" — n64brew explicitly says byte `$00` is not part of that configuration. The detection proposal itself is right. |
| 03-gamecube.md | PASS WITH NOTES | Every hardware number in the table verifies against Nintendo's own page, YAGCD and Dolphin's source; one source conflict on the IPL size worth a footnote. |
| 04-borrowing-and-licence.md | FAIL | Two blocking numeric defects: the allow-list count ("three files" is four), and an ares own-code estimate built by subtracting two different measurement bases (≈17,000 lines should be ≈27,000). |

## 2. Blocking

| id | file:where | defect | evidence | smallest fix |
|---|---|---|---|---|
| B1 | 04 §2, the allow-list sentence | Says the existing allow-list has "seven entries for three files". It has seven entries across **four** files: the cheat-manager reader has four, the movie writer one, and two test files one each. | `app/tendyemu/tests/scrub.rs` `PROVENANCE_ALLOWED` (line 373): 7 tuples, distinct paths `crates/tendy-nes/src/cheatdb.rs` (×4), `crates/tendy-nes/src/movie.rs`, `crates/tendy-nes/tests/it/movie.rs`, `crates/tendy-nes/tests/it/symbols.rs`. | Change "three files" to "four files". |
| B2 | 04 §1 sizes table (and README verdict line) | "ares' own N64 code ≈ 599 KB ≈ 17,000 lines" does not survive. The vendored figure reproduces exactly against the current tree, but the 9,644,205 B total does not reproduce under any measurement basis tried — all blobs, or source files only — and no commit in ares' history since at least May 2026 has had such a tree (sampled trees run 344–351 blobs, ≈9.9–10.0 MB, with the vendored subset pinned at 9,045,396). Today's like-for-like own code is **155 files, 964,073 B ≈ 27,500 lines** all-blob, or **151 files, 953,493 B ≈ 27,200 lines** sources-plus-headers. Either way the census's ≈17,000 is half of the real size. | GitHub trees API on ares master: `ares/n64/` all blobs = 345 files / 10,009,469 B; the vendored `ares/n64/vulkan/` = 190 files / 9,045,396 B (exact match to the spec's vendored figure); own code = the difference, 964,073 B. The spec's total minus the vendored figure (598,809 B ≈ 17,100 lines) is therefore not a current fact about the repository. A probe of commits touching `ares/n64` back to May 2026 found no tree matching 314 files / 9,644,205 B. | Replace "≈ 599 KB ≈ 17,000 lines" with "≈ 964 KB ≈ 27,000 lines" in 04 §1, and "≈17,000 lines" with "≈27,000 lines" in the README verdict. The verdict itself survives: tendy-gba is 25,881 lines today, so "one GBA-sized core" still holds — and the corrected number supports it better. |
| B3 | 02 §2.1, the byte-order rationale | "The first word of the cartridge is also the initial PI BSD DOM1 register value, so its low byte is a latency setting, not magic." The first clause is false: per n64brew's ROM Header page, byte `$00` is a **reserved** constant (`0x80` in all known commercial games) and is "sometimes erroneously believed to be part of the PI BSD DOM1 configuration flags (next 3 bytes) but is actually not part of the configuration". The DOM1 flags are bytes `$01`–`$03` (RLS/PGS packed in `$01`, PWD in `$02`, **LAT in `$03`**). The conclusions survive — the low byte is indeed the latency setting, and matching three bytes is right, endorsed by the same page ("if you are an emulator author, please make sure that your emulator can load a ROM with arbitrary values in these first 4 bytes"). Replica cartridges may tune the DOM1 fields, so non-`0x40` fourth bytes exist in the wild. | n64brew.dev/wiki/ROM_Header, sections "Reserved" and "PI BSD DOM1 config"; n64brew.dev/wiki/IPL3 confirms IPL2 reads the first 4 bytes and treats byte 1–3 as PI timings. | Rewrite the sentence: byte `$00` is a reserved constant, bytes `$01`–`$03` carry the PI BSD DOM1 flags whose last byte is the latency setting, and the loader matches a fixed three-byte prefix while tolerating the rest. The proposed matcher is unchanged. |

## 3. Notes

| id | file:where | defect | evidence | smallest fix |
|---|---|---|---|---|
| NOTE1 | 04 §1, sizes table header | The table says "from GitHub tree metadata" but the rows mix bases: Dolphin's 2,060 files / 15,125,183 B is a source-files-only subset (all blobs: 2,157 / 15,491,078), gopher64's 905,142 B is Rust sources only (all blobs 164 / 8,341,796), while the ares figures mix a total the current tree does not reproduce with a vendored figure that reproduces exactly (see B2). Dolphin's and gopher64's numbers are exact but the filter is not stated. | GitHub trees API, same queries as B2, on Dolphin master and gopher64 main. | State the basis per row ("all files" or "source files only"), and re-measure ares per B2. |
| NOTE2 | 01 §7, cap rationale | "it is four times the largest state either system can produce" — 64 MiB is ≈1.5× the GC's largest state (~45.1 MB) and ≈7.9× the N64's 8 MiB-DRAM blob (8,533,824 B). The cap recommendation stands on the 1.5× alone. | Arithmetic on the 01 §4 blob tables: 45,117,440 B and 8,533,824 B. | Re-word: "more than the largest state either system can produce". |
| NOTE3 | 01 §7/§8 vs D5 | The refusal tables present the 1.5 GiB direct-file guard and compressed-disc refusals as live behaviour, while README D5 and 02 §4 schedule that guard "only when GC is scheduled". As written, 01 describes a feature D5 defers. | README decision table; 02 §4; 01 §7/§8 rows. | Mark those rows "when GC is scheduled" or move them to a GC-only list. |
| NOTE4 | 03 §2, IPL size | "2 MiB mask ROM" conflicts with YAGCD's memory map, which lists "1MB IPL (mapped here at bootup)" at `0xFFF00000`. Dolphin's IPL device sets `ROM_SIZE = 0x200000` (2 MiB, IPL plus fonts), which supports the spec's number — but the spec cites YAGCD. | YAGCD memory-map line; Dolphin `Source/Core/Core/HW/EXI/EXI_DeviceIPL.h` line 43. | Add "(Dolphin's IPL device maps 2 MiB; YAGCD's map shows a 1 MiB window)" or cite Dolphin. |
| NOTE5 | README slices | "each with a named test", but the F1–F3 rows name none (S1–S10 and G4–G6 all do; G1–G3 carry pass marks). | README slice table. | Name one test per F row (the contract rows already exist in the repo). |
| NOTE6 | 02 §1, PIF row | "2 KiB boot ROM" — n64brew puts the PIF's VR4300-visible ROM at 1,984 bytes (the 2 KiB figure is close but rounded; the 64 B PIF-RAM figure next to it is exact). | n64brew.dev/wiki/PIF-NUS, "Internal ROMs and RAM". | Say "1,984-byte boot ROM" or "≈2 KiB". |
| NOTE7 | 01 §1.2 site table | Every row points at the right symbol; a few line numbers drift by 1–4 lines (the old-battery helper starts at 338, cited 340; the folder helper at 415, cited 419; the audio rate function at 653, cited 654; the menu bit helper is exact at 185). | Read of each cited site in the repo. | Optionally re-pin, or add "±4" to the table note. |

## 4. Verified

Claim | source or method | result
---|---|---
182,381 lines of Rust today | `git ls-files '*.rs' | xargs wc -l` in the worktree | exact match
ares licence "custom ISC wording, no SPDX id" | `gh api repos/ares-emulator/ares` (NOASSERTION) + LICENSE text read | exact (ISC-style text)
parallel-rdp MIT © 2020 Themaister | `gh api` (MIT) + LICENSE text | exact
Dolphin GPLv2+ aggregate GPLv3 | `gh api` (NOASSERTION) + COPYING text | exact
mupen64plus-core GPLv2 | `gh api` (NULL spdx) + LICENSES text ("GNU General Public License version 2") | exact
gopher64 GPL-3.0, 1398★ | `gh api` | exact
gecko GPL-3.0, 436★ (ioncodes) | `gh api` | exact
lazuli no licence, 277★ (vxpm) | `gh api` (license null) | exact; "none detected → all rights reserved" is a fair reading of an unlicensed repo
rustcube Apache-2.0, 44★ (msierks) | `gh api` | exact
r64emu GPL-3.0, 177★ (rasky) | `gh api` | exact
r64 MIT, 21★ (georgemorgan) | `gh api` | exact
rustendo64 Apache-2.0, 649★ (yupferris) | `gh api` | exact
WillKirkmanM/N64 GPL-3.0, 7★ | `gh api` | exact
RustyN64 Apache-2.0, 3★ (doublegate) | `gh api` | exact
n64-systemtest MIT, 90★ (lemmy-64) | `gh api` | exact
PeterLemon/N64 Unlicense | `gh api` | exact
n64brew is CC BY-SA 4.0 | the wiki's own copyright page | exact
tendy-gba ≈ one GBA-sized core | `git ls-files` wc: tendy-gba = 25,881 lines | holds (and holds better with B2's corrected ≈27,000)
Dolphin 2,060 files / 15,125,183 B in Source/Core | trees API, `.cpp`+`.h` filter on current master | exact match
15,125,183 ÷ 35 ≈ 430,000 | arithmetic | exact (432,148)
430,000 > 2 × 182,381 ("more than twice") | arithmetic | holds (2.36×)
gopher64 63 `.rs` files / 905,142 B | trees API | exact match; ÷35 = 25,861 ≈ 26,000
ares total 9,644,205 B | trees API, all blobs and a source-only basis both tried, plus a history probe back to May 2026 | does not reproduce; see B2. Own code today: 155 files / 964,073 B (all blobs), 151 / 953,493 sources-plus-headers |
ares vendored 9,045,396 B | trees API, all blobs under `ares/n64/vulkan/` | exact match
disc 1,459,978,240 bytes | YAGCD DVD chapter + Wikipedia storage table | exact
1.36 GiB never fits a 64 MiB archive entry | arithmetic (1,459,978,240 / 2^30 = 1.36) | holds; the ratio ≈21.8× is never stated in the spec (nothing left from an earlier draft)
64 MiB archive-entry cap exists today | `crates/tendy-detect/src/archive.rs:33` `MAX_ENTRY_BYTES = 64*1024*1024` | exact
`Machine` gap table 23 required + 6 provided = 29 | `crates/tendy-core/src/lib.rs` trait read, one row per method | exact
the 6 provided methods named | `state_refusal`, `tick_rtc`, `set_sgb_border`, `set_tilt`, `disk_side`, `next_disk_side` have default bodies | exact
`SystemKind` four variants today; tags 4 bytes each | `lib.rs:12` + `tag()` | exact
`ALL` becomes `[SystemKind; 6]`, legacy magic → `Option<[u8;4]>` | `lib.rs:25`, `lib.rs:70` (`[u8;4]` today) | consistent with the code; the zero-byte rationale in 01 §1 is sound
container `VERSION: u16 = 1` today, spec bumps to 2 | `crates/tendy-core/src/state.rs` | confirmed; the spec never restates v2 as current
`Capability::BootRom = 4` | `lib.rs` enum | exact
Capabilities 0–19 keep their numbers | enum read: current values 0–15 (`ChannelMask`…`RunAhead`), so the spec's new values start at 16 | holds
Rewind: "the four current systems keep 10 s" | `app/tendyemu/src/rewind.rs` default depth 10 s | exact
01 cites `display.rs` line 83 for picture sizes | read: `native_size` at 81, first size arm at 83 | lands
R4300i 93.75 MHz | n64brew VR4300; Copetti N64 CPU chapter | exact
24 KiB L1 (16 I + 8 D), external 32-bit bus | Copetti N64 CPU chapter | exact
RSP 62.5 MHz, 4 KiB IMEM + 4 KiB DMEM | n64brew RSP page | exact
RDP 62.5 MHz, 4 KiB TMEM | n64brew DPC_CLOCK ("62.5 Mhz on standard N64") + RDP page | exact
RDRAM 4/8 MiB, 9th bit for RDP/VI | n64brew RDRAM page + Copetti | exact
IPL3 at `$0040`–`$0FFF` (4,032 bytes = `$0FC0`) | n64brew IPL3 page ("offsets 0x40-0x1000", "0x0FC0 bytes") | exact
entry point at `$0008`; IPL3 copies 1 MiB from `$1000` | n64brew ROM Header + IPL3 | exact
CIC set 6101/6102/6103/6105/6106 | n64brew IPL3 CIC table (six variants, five NTSC pairs) | exact
AI: 16-bit stereo; rate = VI clock ÷ (`DACRATE`+1); 1103 → 44,136 Hz NTSC | n64brew Audio Interface page states the same formula and the same 1103/44,136 example | exact (paraphrase, not copied)
AI DMA delayed-carry bug (+0x2000 on exact page-boundary finish) | n64brew Audio Interface | exact
Controller Pak 32,768 B = 128 × 256-byte pages, 5 reserved | n64brew Controller Pak page | exact
PIF RAM 64 B; boot ROM ≈2 KiB | n64brew PIF-NUS (PIF-RAM 64 bytes; PIF-ROM 1,984 bytes) | RAM exact; ROM rounds (NOTE6)
PIF is HLE, no PIF image in v1; `BootRom` capability value 4 | 02 §3 + `lib.rs` | consistent
GC detection: Wii magic `5D1C9EA3` at `$0018`, GC magic `C2339F3D` at `$001C`, disc ID 6 bytes, region at `$0003` | WiiBrew Wii Disc page | exact; refusing RVZ/WIA on licence grounds is sound (no GPL tooling needed)
Gekko "Nintendo documents 485 MHz, the console reports 486,000,000 Hz" | Nintendo's own Technical Details page (485 MHz); YAGCD (`0x800000FC` = 486000000) | exact
583.2 M instr/s = 486 MHz × 1.2 | arithmetic | exact
L1 32+32 KiB, L2 256 KiB, paired singles, 750CXe derivative | Nintendo page + YAGCD + Wikipedia | exact
Flipper 162 MHz | Nintendo page + YAGCD (`0x800000F8` = 162000000) | exact
EFB ≈2 MiB + texture cache 1 MiB, 24-bit Z | Nintendo page + YAGCD + Wikipedia | exact
TEV 16 stages, 4 inputs/1 output | libogc `gx.h` `GX_MAX_TEVSTAGE 16`; Wikipedia | exact
DSP 81 MHz, 64 ADPCM channels at 48 kHz, IRAM 8K+IROM 8K, DRAM 8K+DROM 4K | Nintendo page (verbatim numbers) + YAGCD | exact
ARAM 16 MiB, 81 MHz, 8-bit bus | Nintendo page + YAGCD East-Bridge text | exact
IPL 2 MiB at `0xFFF00000`, first bytes name Nintendo and ArtX | YAGCD (`(C) 1999-2001 Nintendo … (C) 1999 ArtX Inc.`) + Dolphin `ROM_SIZE = 0x200000` | exact with the YAGCD-window conflict noted (NOTE4)
Memory cards 512 KiB / 2 MiB / 8 MiB, 8 KiB sectors, two slots | Nintendo page + YAGCD (2048-block max ⇒ 8 KiB blocks) | exact
DVD CAV, 128 ms average access | Nintendo page + YAGCD | exact
Scrub test | `cargo test --test scrub` after `git add` (see §6) | pass
`EMULATORS` lacks Dolphin, gopher64, mupen64plus, gecko, lazuli, rustcube | `scrub.rs:350` list read (17 names, none of the six) | confirmed; 04 §4's ask is real
Allow-list count | `scrub.rs:373` | seven entries, four files → B1
Slice graph acyclic; every dependency exists | README table walk | pass
D1–D5 recommendations agree across README/01/02/03/04 | cross-read | agree; D1=A in README and 04 §7; GC route C in 03; 02 HLE-first/software
SPEC amendment quotes SPEC.md exactly and would apply cleanly | SPEC.md §1, §3, §4, §6 read; principle 3 "does not apply" is a reading consistent with SPEC.md's own carve-out; §10's "new systems out of scope for v0.1" is untouched and still true | pass
Phrase sweep (25 distinctive phrases) | grep of the specs against a 40-file corpus of n64brew, YAGCD, WiiBrew, Nintendo, libogc, Wikipedia pages | no verbatim sentence reuse; every hit is a fact or a standard phrase (e.g. "5 reserved" hit only an unrelated YAGCD register-bit line)

## 5. Checked and could not verify

| item | what would settle it |
|---|---|
| "Nintendo documents 485 MHz" is the *spec-sheet* figure | Verified against Nintendo's own published Technical Details page (485 MHz). If the intent was the 2001 Architecture Guide specifically, a copy of that PDF would settle the citation precisely. |
| Dolphin's aggregate licence as "GPL-3 compatible" | The COPYING text itself states the aggregate is GPLv3-compatible; a lawyer's opinion would settle it for the public promise in 03, but for spec purposes the upstream's own statement is the right source. |
| Whether ares' per-file SPDX headers override the repo licence for ported files | 04 §3.1's check-each-file procedure is the right mechanism; the sweep of all 314 headers was out of scope here. |
| N64 VI 60/50 Hz | Settled indirectly: n64brew's Video Interface page gives the 525-line NTSC / 625-line PAL timing the 60/50 Hz claim rests on. A dedicated fetch of the refresh-rate row would make it a standalone row. |

## 6. Gate run

Run after `git add`ing this file, with the private extra list enabled:
**4 passed; 0 failed** (all four gates, this file included). The gate initially flagged three lines
that named an emulator alongside a source-extension token; they were reworded to name the filter in
plain words instead. This file uses no drive-letter paths and no internal identifiers, and names
other emulators only in licence, size and comparison contexts.

## 7. Overall verdict

The spec set is fact-checkable almost everywhere and passes almost everywhere: the licence census is
exact, the star counts are exact, the repo contract table is exact down to the method count, and the
GameCube hardware table reproduces Nintendo's own published numbers. Three defects need fixing before
the owner acts on it, all small and all with settled evidence: the allow-list says three files where
the code has four; the ares own-code figure of ≈17,000 lines does not reproduce from any current
commit of the repository, where like-for-like own code is ≈27,000 lines (the "one GBA-sized core"
verdict survives the correction); and 02's byte-order rationale repeats a header misconception that n64brew's ROM Header
page explicitly corrects, even though the three-byte matcher it proposes is the right design and the
same page endorses it. With those three fixes and the notes folded in, this spec is safe to act on.
