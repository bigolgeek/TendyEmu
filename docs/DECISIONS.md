# Decisions

Owner decisions that change what the spec or the design says. Newest first. Each row names where it landed, so
the document and the code behind it can be checked against this list.

| Date | Decision | Landed in |
|---|---|---|
| 2026-12-12 | **Game & Watch v1 is sixteen models, following the build (product ruling; owner ratification pending).** The 2026-12-11 approval summary recorded six devices — recommendation 6's breadth — and `00-foundation.md` §9's amendment text repeated "six models in v1". The same approved `03-game-and-watch.md` §12 already carried S6, "SM511 melody + ten more models", and #225 shipped those ten: `crates/tendy-gnw/src/model.rs` has sixteen, the app's `gnw.model` picker offers sixteen, `tendy-detect` refuses with "sixteen models in v1", and 03 §3.2 says sixteen. Product reconciled `SPEC.md` §3, `00-foundation.md` §9 and §5.2, `03-game-and-watch.md`'s remaining six-device wording and the M24 README to sixteen rather than leave the approved contract describing a build that no longer exists. This is a product scope ruling: the owner should ratify sixteen, or descope the ten SM511 models, at the next gate; if descoped, `MODELS`' six SM5A/SM510 rows remain the original v1 set. | `SPEC.md` §3; `docs/specs/m24/00-foundation.md` §9, §5.2; `docs/specs/m24/03-game-and-watch.md`; `docs/specs/m24/README.md` |
| 2026-12-11 | **M24: nine more Nintendo systems, approved as specced.** Sufami Turbo, Satellaview, e-Reader, 64DD, Virtual Boy, Game & Watch, Pokemon Mini, DS (DSi later), GameCube. Supersedes the 2026-11-30 "GameCube is not" half: under GPL-3.0-or-later GameCube is in, behind a speed-gated spike (GC.S1), vendoring gecko (GPL-3.0); if GC.S1 fails, eight systems ship. Owner took all six recommendations: GameCube in after the spike; two releases (small systems first, DS + GameCube after); port with notices where a compatible core exists, clean-room for Sufami Turbo, Satellaview and the 64DD containers; DS interpreter first, no JIT; Virtual Boy defaults to anaglyph; six Game & Watch devices including Donkey Kong. SPEC.md grows per `00-foundation.md` §9. | `docs/specs/m24/` README Decisions, `00-foundation.md` §9 |
| 2026-12-11 | **TendyEmu moves to `GPL-3.0-or-later`**, from the release after 0.3.0. Reason: GPL emulator sources (Dolphin, melonDS, ...) become portable, which opens GameCube, Wii, DS and 3DS. It reopens the GameCube ruling (D1 = A, N64 only, `docs/specs/n64-gc/`) for a later decision. Releases 0.1.0-0.3.0 stay MIT OR Apache-2.0; every commit is the owner's or his agents', so no contributor consent is needed. | SPEC §6 item 6; `LICENSE`; `docs/licences.md`; `scripts/third-party-licenses.py`; `docs/specs/n64-gc/` notes |
| 2026-11-30 | **Nintendo 64 is added; GameCube is not.** (GameCube half superseded 2026-12-11, M24) N64 is a port of ares (ISC) and parallel-rdp (MIT), so the app keeps `MIT OR Apache-2.0`. GameCube stays out of scope because no permissively licensed core exists — every complete one is GPL — and the GPL-3.0 route (D1 = B) was declined. Revisit only if a permissive core appears. | `docs/specs/n64-gc/` README D1; `04` §5 |
| 2026-11-26 | **Per-ROM files live in per-system folders** under the config folder (`<system>/saves/`, `states/`, `screenshots/`, `recordings/`, `cheats/`, `movies/`), not beside the ROMs. Saves the old apps wrote beside a ROM are adopted on first write. | SPEC §7; DESIGN §6.3, §6.5 row 4, Q7 |
| 2026-11-28 | **Super Game Boy follows the cartridge, not a setting.** #85 supersedes the 2026-11-26 row: with
Console = Auto, a cartridge whose `$0146` is `$03` (and that is not a colour cart) opens as SGB, so its border
and SGB sound work without anyone finding a setting. Console = SGB by hand still works, and DMG or Colour
still override Auto. Reverting is one line in `app/tendyemu/src/app.rs` (the Auto arm of the console match). |
DESIGN §3.2 row 7, §3.6 C1; `app/tendyemu/src/app.rs` |
| 2026-11-26 | ~~**Super Game Boy is manual only.**~~ superseded 2026-11-28 | The Game Boy core never reads the cartridge's SGB flag, so detection never selects SGB; it stays a setting. | DESIGN §3.6 C1, Q14 |
| 2026-11-26 | **SNES high-resolution (512-wide) and 239-line output go to the backlog.** The SNES core draws 256x224; the rest is new work, not part of the merge. | DESIGN §3.6 C7; backlog issue |

Standing answers taken from the design's recommendations (no owner objection raised, recorded so the choice is
visible): Q1 keep the Game Boy copy of the SPC if a shared crate cannot hold both outputs byte-identical; Q2 SNES
signature threshold 8 of 13; Q3 RGBA8888 at the frame boundary; Q4 `tendy-gba` may depend on `tendy-gb`; Q5 port
the system-only front features in #25-#27; Q8 a "Find the NES app folder" button on first run; Q9 the update check
is a manual menu row; Q13 64 MiB archive entry cap; Q15 new save states are containers the old apps cannot read.
