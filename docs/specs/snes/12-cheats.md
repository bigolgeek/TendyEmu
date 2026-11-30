# 12. Cheat codes: Game Genie and Pro Action Replay

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/COMPAT-snes.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md`, `docs/SGB-SOUND.md` and `jobs/…` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** none · **Size:** M
**Library rows:** 0 — no row may change: the sweep runs with no codes (§5).

## 1. Why

`SPEC.md` §3, out of scope for v1: *"SGB-equivalent extras, link cable, cheats, movie/TAS playback and
recording, …"*. This issue is the *cheats* item: the player types a published Game Genie or Pro Action
Replay code for a cartridge they own, turns it on, and the game behaves as the code's sheet says.

## 2. What the hardware does

**The two formats.** fullsnes "SNES Cart Cheat Devices", "Code Format Summary":

| device | format | written as | patches |
|---|---|---|---|
| Pro Action Replay | `AAAAAADD` | *"raw 8-digits"* | *"WRAM"* |
| Pro Action Replay Mk2/Mk3 | `AAAAAADD` | *"raw 8-digits"* | *"WRAM/ROM/SRAM"* |
| Game Genie / Game Mage | `DDAA-AAAA` | *"encrypted 4-4 digits"* | *"ROM/SRAM"* |

**Pro Action Replay.** fullsnes "SNES Cart Cheat Devices - Code Formats": *"AAAAAADD ;-address (AAAAAA)
and data (DD)"*; *"Address can be a ROM, SRAM, or WRAM location. Patching cartridge memory (both ROM and
SRAM) is implemented by hardware (supported by PAR2-PAR3 only …). Patching WRAM is done by software
(rewriting the values on each Vblank NMI). WRAM addresses must be specified as 7E0000h-7FFFFFh (mirrors at
nn0000h-nn1FFFh aren't recognized by the BIOSes)."* Special codes in the same section: *"PAR 7E000000 - Do
nothing"* (*"required as padding value"*); *"PAR FE0000xx..FFFFFFxx - Pre-boot WRAM patch (PAR1 only)"*;
*"PAR 00600000 - Disable Game's NMI handler (PAR3 only)"*; *"PAR DEADC0DE - Special Multi-Byte Code
Prefix"*.

**Game Genie.** Same section: *"DDAA-AAAA ;-encrypted data (DD) and encrypted/shuffled address
(AA-AAAA) [...] Address can be a ROM, or SRAM location (internal WRAM isn't supported). To decrypt the code,
first replace the Genie Hex digits by normal Hex Digits:"*

```
Genie Hex:    D  F  4  7  0  9  1  5  6  B  C  8  A  2  3  E
Normal Hex:   0  1  2  3  4  5  6  7  8  9  A  B  C  D  E  F
```

*"Thereafter, DD is okay, but AAAAAA still needs to be deshuffled:"*

```
ijklqrst opabcduv wxefghmn   ;Genie Address (i=Bit23 ... n=Bit0)
abcdefgh ijklmnop qrstuvwx   ;SNES Address (a=Bit23 ... x=Bit0)
```

Read as a bit map (`G` = the 24-bit address after the digit substitution, `S` = the SNES address), the
two lines say, from S bit 23 down to S bit 0:
`S23..S20 = G13..G10`, `S19..S16 = G5..G2`, `S15..S12 = G23..G20`, `S11 = G1`, `S10 = G0`,
`S9 = G15`, `S8 = G14`, `S7..S4 = G19..G16`, `S3..S0 = G9..G6`. (This table is the two quoted lines
rewritten, not a second source; `genie_bit_map_matches_fullsnes` checks every one of the 24 bits against
the two strings.) fullsnes "SNES Cart Cheat Devices - Game Genie": *"All three versions support only 5
codes to be entered."*

**How a device applies a code.** fullsnes "SNES Cart Cheat Devices - Theory": ROM patches are done either
by *"rewrite ROM-image in RAM once before game starts (GF/FFE/emulators)"* or by *"patch on ROM reading (by
watching address bus) (GG and PAR2-3)"*, and *"Both are basically having same results, there may be some
variations concerning memory mirrors"*; WRAM patches are *"Implemented by rewriting WRAM upon NMI"*; SRAM
can be patched *"on SRAM reading (like hardware based ROM patches) (GG and PAR2-3)"*, and *"SRAM is usually
checksummed, so SRAM patches need to be usually combined with ROM patches"*.

`UNVERIFIED:` which CPU addresses a ROM read patch catches when the same ROM byte is visible at several
mirrors (`$00:8000` and `$80:8000`, LoROM's two halves). fullsnes says only that mirrors *"may"* vary.
**Decision:** a ROM code patches the ROM byte, so every CPU address that maps to that ROM offset through
the cartridge's own map (`src/cart/map.rs`) reads the patched value — the "rewrite the image" behaviour
fullsnes attributes to emulators. Test that settles it on hardware: a code on a FastROM title read at both
`$00:xxxx` and `$80:xxxx` with a real Game Genie; `rom_code_patches_every_mirror` pins the decision.

`UNVERIFIED:` the exact moment a PAR's NMI hook writes WRAM relative to the game's own NMI handler. fullsnes
says "on each Vblank NMI"; the PAR's handler runs first because it hooks the NMI vector (fullsnes "SNES Cart Cheat Devices - Pro
Action Replay I/O Ports": PAR1 code 2 is *"used as NMI vector.LSB"*, PAR3 code 5 is *"always NMI.LSB"*). **Decision:** at the start of V-blank (V=225,
the event that sets the NMI flag, `src/bus.rs:712-718`), before the CPU takes the NMI. Test that settles
it: a hand-built image whose NMI handler reads the patched WRAM byte first thing must see the patched
value (`par_wram_write_lands_before_the_nmi_handler`).

## 3. What we build

Port the shape of gb-rust's `src/cheats.rs` (read-only; *"Both are read patches, which is what
the hardware is … The bus asks this book after its normal decode, and an empty book is one branch."*) to
`src/cheats.rs`, with the SNES formats:

- `Code::parse(text)`: `XXXX-XXXX` (with the dash) is **Game Genie**; `XXXXXXXX` (no dash) is **Pro Action
  Replay**. Both formats are eight hex digits, so the dash is the only thing that tells them apart; this is
  the convention fullsnes writes them in (`DDAA-AAAA` vs `AAAAAADD`), and it is a decision. Refusals, each
  a word the notice prints (gb-rust `ParseError::label`): `too short`, `not hex`, `bad length`,
  `unsupported` (`FE/FF` pre-boot, `00600000`, `DEADC0DE` and anything after it), `wram genie` (a Game
  Genie code that decodes into `$7E-$7F` — *"internal WRAM isn't supported"*). `7E000000` parses and does
  nothing (*"Do nothing"*).
- `CheatBook` in `Bus` (`Bus` gains `cheats: CheatBook`, as gb-rust's `src/bus.rs:141`):
  - **Read patches** (Game Genie, and PAR codes whose address maps to ROM or SRAM): `Bus::read` asks the
    book after its normal decode — `if !self.cheats.is_empty() { value = self.cheats.read(addr, value) }`
    — keyed by ROM offset / SRAM offset (§2's decision). The empty book costs one branch.
  - **WRAM writes** (PAR codes in `$7E0000-$7FFFFF`): written into `Bus::wram` at the V=225 event,
    before the NMI is taken. Addresses outside `$7E-$7F` that are not ROM or SRAM are refused (`not
    patchable`).
  - **No device limits.** fullsnes's table gives the devices their own caps (Game Genie *"5 (of 6)"*
    hardware patches, PAR2 *"0/2/4 (of 4)"* hardware and *"100"* software, PAR3 *"1/5 (of 7)"* and
    *"100"*); the emulator has no register file to run out of, so it applies every enabled code. Owner
    question Q3.
- `CheatBook::from_entries(entries, cart) -> (CheatBook, Vec<String>)` builds the book for one cartridge
  and returns a notice per refused code (gb-rust `cheats.rs:256`).

### 3.1 Determinism

A code changes what the machine computes, so it is applied **inside the machine**, at two fixed points: a
read patch on every matching read, a WRAM write at V=225. Nothing depends on the window, the wall clock or
the frame pacer, so the headless run, the window, run-ahead (16) and a movie (13) all apply a code at the
same cycle. The book is **configuration, not state** (gb-rust: the book is rebuilt from the config file,
`System::apply_cheats`): it is not in `encode_state`, `STATE_VERSION` does not move, and a state load keeps
the book that is on now — a rewind (11) or a slot load never toggles a code. A movie (13) records the
enabled codes in its header and plays with exactly those. Proofs: `cheats_are_deterministic` (600 frames
with a WRAM and a ROM code, twice, same checksum) and `state_load_keeps_the_cheat_book`.

### 3.2 Front end — gb-rust's, unchanged in shape

- **Storage:** one `config.toml` section per cartridge, gb-rust's format
  (`src/config.rs:604-672`, writer `:1059-1070`):

  ```toml
  [cheats."<HEADER TITLE> [<crc32 in hex>]"]
  enabled = "DD32-6DAD"
  disabled = "7E0019FF"
  ```

  The key is `"<title> [<crc32>]"`, built from `System::cart_identity()` (`gb-rust cheats::key_for`,
  `src/cheats.rs:236`). Codes keep the spelling the player typed. The two codes above show the two
  formats only; they are not codes for any cartridge.
- **Menu:** `Game > Cheats >` level: a value line naming the section key (where to type codes), then one
  row per code, `Cheat code   DD32-6DAD  < on | off >`, live; gb-rust's `Level::Cheats`,
  `Kind::Cheat(n)`, `Effect::CheatSection` (`src/menu.rs:40`, `:107-108`,
  `:733-770`). Code entry is by editing `config.toml`; the drawer has no text field (it has none in v1
  either; `docs/spec-menu-status-bar.md` A6 lists *"cheat-code entry UI"* as out of scope for the drawer).
  While a movie records or plays the rows are `(locked)`.
- **Bar:** while at least one code is on, the word `CHEATS n` after the title; a refused code is a timed
  notice `cheat DD32-6DA: bad length`.
- **CLI:** none. (`--frames` reads no config cheats, so the sweep is unaffected.)

### 3.3 Where it lives, and the frozen surface

- NEW `src/cheats.rs`; `src/bus.rs` (book, read hook, V=225 write); `src/config.rs` (the section parser
  and writer); `src/menu.rs`, `src/settings.rs` (the level); `src/status_bar.rs` (the word).
- **Frozen surface, changed deliberately:**
  - `src/lib.rs`: one additive line, `pub mod cheats;`.
  - `src/system.rs`: one additive method with a default body, `fn apply_cheats(&mut self, entries:
    &[CheatEntry]) -> Vec<String> { Vec::new() }`, and its delegation line in `impl System for Machine` —
    gb-rust's signature (`src/system.rs:363`). Needed because the front end holds the
    machine as `Box<dyn System>` (`src/main.rs:239`); `docs/DESIGN.md` §2.8 names cheats as a v2 addition:
    *"SPEC §3 keeps link, rewind, cheats and the debugger out, so the trait carries no method for them and
    a v2 lands them as additions with a default body where possible."*
  - `src/machine.rs`, `src/addr.rs`, `src/ppu/regs.rs`: no change.

## 4. What we do not build

- Not a trainer or a code database: no built-in codes, no search, no "find the lives counter" tool
  (fullsnes's "Cheat Finders" are a device feature, not a code format).
- No Gold Finger, Front Far East, X-Terminator or Game Mage-specific formats (fullsnes lists them;
  `SPEC.md` §3 does not).
- No `DEADC0DE` program hooks, no pre-boot codes, no NMI-disable code — refused by name.
- No in-drawer text entry; codes are typed into `config.toml`.
- No per-title rule anywhere in the code path.

## 5. Acceptance

1. `cargo test --release` green, including §6.
2. `genie_bit_map_matches_fullsnes`: all 24 address bits and the 16-entry digit table equal fullsnes's two
   lines.
3. `genie_decode_round_trip`: encoding a (data, address) pair with the inverse map and decoding it returns
   the pair, for every address bit set alone.
4. A Game Genie code on a hand-built LoROM image changes the byte the CPU reads at the decoded address and
   at its `$80`-bank mirror (`rom_code_patches_every_mirror`); with the code off the image's checksum is
   the no-cheat checksum (`disabled_code_changes_nothing`).
5. A PAR WRAM code holds its byte across frames while the image rewrites it in its main loop, and the NMI
   handler sees it (`par_wram_write_lands_before_the_nmi_handler`).
6. `cheats_are_deterministic`, `state_load_keeps_the_cheat_book`.
7. **Population: no row changes** — `--frames` never builds a book (`headless_runs_without_cheats`); the
   sweep is not re-run.
8. Config round trip: a file with two sections loads, re-saves byte-identically, and a default file has
   no `[cheats.` line (`cheat_sections_round_trip`, `default_config_has_no_cheat_section`).
9. Live check (owner's eye): a code from a Game Genie sheet for a library cartridge has the sheet's effect.
   `UNVERIFIED:` until this check, that §2's decode matches real published codes.

## 6. Tests to write

`src/cheats.rs` unit tests: `parse_genie_with_dash`, `parse_par_without_dash`,
`refusals_are_named` (each `ParseError`), `par_7e000000_does_nothing`, `genie_into_wram_is_refused`,
`six_genie_codes_all_apply`, `genie_bit_map_matches_fullsnes`, `genie_decode_round_trip`. `tests/cheats.rs`:
`rom_code_patches_every_mirror`, `sram_code_patches_reads`, `disabled_code_changes_nothing`,
`par_wram_write_lands_before_the_nmi_handler`, `cheats_are_deterministic`,
`state_load_keeps_the_cheat_book`, `headless_runs_without_cheats`. `tests/config.rs`:
`cheat_sections_round_trip`, `default_config_has_no_cheat_section`. `tests/menu.rs`:
`cheat_rows_toggle_and_lock_during_a_movie`.

## 7. Risks and open questions for the owner

- **Q1. Dash rule.** `XXXX-XXXX` = Game Genie, `XXXXXXXX` = PAR. A Game Genie code typed without its dash
  is read as PAR and lands somewhere else. Default: the dash rule, plus the notice naming the format it was
  read as (`cheat 7E0019FF: PAR, WRAM $7E0019`). Alternative: a `genie:`/`par:` prefix.
- **Q2. Mirrors** (§2's first `UNVERIFIED:`). Default: patch the ROM byte everywhere it is visible.
- **Q3. Device limits.** Default: none (every enabled code applies). Alternative: enforce the Game
  Genie's five and refuse the sixth with `limit 5`.
- **Risk:** the read hook is on the hottest path in the crate (`Bus::read`); the empty-book branch must
  not show in the headless timing. `cheat_hook_costs_one_branch` (a bench, not a gate) reports it.
- **Risk:** `src/config.rs` today has no sections ("unknown key = notice", `docs/DESIGN.md` §10.4); the
  section parser is gb-rust's v2.3 addition and must keep every existing file loading
  (`existing_config_files_still_load`).

Size: M
Depends on: none
