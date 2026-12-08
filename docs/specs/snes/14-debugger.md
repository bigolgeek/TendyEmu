# 14. Memory viewer and debugger

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md` and `docs/SGB-SOUND.md` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** none · **Size:** L
**Library rows:** 0 — a debugger only reads the machine and steps it the way `run_frame` does; no pinned row in
`baselines/pins.toml` may change (§5).

## 1. Why

`SPEC.md` §3, out of scope for v1: *"… movie/TAS playback and recording, memory viewer/debugger, MSU-1
audio, …"*. `docs/DESIGN.md` §2.8 left the seam for it: *"SPEC §3 keeps link, rewind, cheats and the
debugger out, so the trait carries no method for them and a v2 lands them as additions with a default body
where possible."*

The player (or the owner, chasing a `blank` row of the sweep) opens a panel
over the picture, reads any memory the console has, sees the CPU's registers and the next instructions,
steps one instruction or one frame, and stops the game when the CPU reaches an address.

## 2. What the hardware does

The debugger shows hardware state; it adds none. The facts it must respect:

- **Reading an I/O register is not free.** Many reads have side effects, so a viewer must never perform a
  bus read of them: `$2139/$213A` advance the VRAM address (snes.nesdev.org "PPU registers",
  VMDATAREAD: *"On $2139 read: value = vram_latch.low / If address increment mode == 0: vram_latch =
  [VMADD] / Increment VMADD"*); `$213F` *"also resets the latch flag (bit6), and resets the two OPHCT/OPVCT
  1st/2nd-read flipflops"* (fullsnes "213Fh - STAT78"); `$2137` latches the counters (fullsnes "2137h -
  SLHV": *"Reading from this register latches the current H/V counter values"*); a `$4016`/`$4017` read
  *"automatically generates a clock pulse"* on the pad port (fullsnes "SNES Controllers I/O Ports - Manual
  Reading").
- **The memories.** WRAM 128 KiB (`src/lib.rs` `WRAM_SIZE`, fullsnes "SNES Memory Work RAM Access"), VRAM
  64 KiB, OAM 544 bytes, CGRAM 256 words, APU RAM 64 KiB (`src/lib.rs` `VRAM_SIZE`, `OAM_SIZE`,
  `CGRAM_SIZE`, `APU_RAM_SIZE`, each sourced in `docs/DESIGN.md` §2.1). VRAM, OAM and CGRAM are not on the
  CPU's address bus (fullsnes "SNES Memory", "Video Memory (OAM/VRAM/CGRAM)": *"Video memory isn't mapped to
  the CPU bus, and can be accessed only via I/O ports"*), and APU RAM is the sound CPU's, reached only through *"2140h - APUI00 - Main CPU to Sound CPU
  Communication Port 0"* and its three siblings (fullsnes "SNES I/O Map"), so the viewer reads all four
  from the arrays the machine holds.
- **The 65816 registers and flags.** A, X, Y (8 or 16 bits by `m`/`x`), S, D, DB, PB, PC, P
  (`nvmxdizc`), E — the fields of `Cpu` (`docs/DESIGN.md` §9.2 rows `Cpu`).
- **An instruction's length depends on the flags.** An immediate operand is one or two bytes by `m` (the
  accumulator group) or `x` (the index group) — `src/cpu/addressing.rs:39`, *"`#imm`, one or two bytes by
  the M or X flag"*, in the module whose sources are fullsnes "CPU Memory Addressing" and "CPU Clock Cycles"
  (its header) — and the opcode table that decodes it is already in the crate
  (`src/cpu/opcodes.rs`, *"[`TABLE`] maps every opcode to the operation it performs and the mode its operand
  uses"*). `UNVERIFIED:` a disassembly past the next `REP`/`SEP`/`XCE` cannot know the flags those will set;
  the listing uses the flags as they stand now and marks every line after such an instruction with `?`.
  Test that settles it: `disassembly_marks_lines_after_rep_sep`.

## 3. What we build

Port the panel of gb-rust's `src/debugger.rs` (read-only: *"The debugger panel's headless
half: four viewers' data, the watch list, the hex-address parser and the key state machine. Nothing here
names macroquad or a window."*) to `src/debugger.rs`, with the SNES's memories and CPU.

### 3.1 Views (`Tab` cycles, gb-rust `View::next`)

1. **CPU** — the register header (`A=1234 X=0000 Y=00FF S=01FF D=0000 DB=7E PB=00 PC=8123 P=nvMxdIzc
   E=0`, `m`/`x` shown by case) and a disassembly of the next 12 instructions from `PB:PC`, built from
   `opcodes::TABLE` and `cpu::addressing::Mode`, operand widths from the current `m`/`x` (§2).
2. **Memory** — the 24-bit CPU bus as a hex view, 16 bytes a row (gb-rust `ROW_BYTES`), cursor, `PgUp/PgDn`,
   `G` + hex digits + `Enter` to go to an address (gb-rust `parse_hex_address_wide`, six digits). Each row is
   labelled with what the map puts there (WRAM, ROM, SRAM, I/O, open bus — gb-rust `Console::region`). A
   byte the debugger cannot read without a side effect — `$2100-$21FF`, `$4000-$43FF` and any coprocessor
   window — is drawn `--`.
3. **Trace** — the newest records of the running instruction trace (#48, §3.6).
4. **Search** — the watch list and the RAM search's hits, while a search exists (#48).
5. **VRAM**, 6. **OAM**, 7. **CGRAM** (as BGR555 words), 8. **APU RAM** — hex views of the arrays.

Tile, tile-map and sprite *pictures* (gb-rust's `Tiles`/`Map`/`Oam` views) are not in this issue (§4).

### 3.2 Stepping and breakpoints

- `Space` — one CPU instruction (gb-rust `Action::StepInstruction`). `N` — run to the end of the frame
  (`Action::StepFrame`).
- `B` — toggle a breakpoint at the cursor's address in the CPU or Memory view (gb-rust `Key::Watch`), up to
  `WATCH_LIMIT = 32`; `D` clears them all (`Key::Clear`).
- A breakpoint is an **execute** breakpoint on a 24-bit `PB:PC`: the machine stops *before* the
  instruction at that address runs, as gb-rust's `step_watching` (*"One frame, an instruction at a time,
  stopping before the instruction at a watched address"*, `src/main.rs:938`). While the
  list is empty, the frame runs through the unchanged `run_frame`; while it is not, through
  instruction steps (gb-rust: *"the price of a breakpoint and is paid only while the list has something in
  it"*). A running trace (§3.6) takes the same instruction-stepping path with no breakpoint armed, because
  a record needs every instruction boundary. Breakpoints stay armed with the panel shut (gb-rust: *"a
  breakpoint is a standing order, not a view"*, `main.rs:1197`); a hit pauses the game and opens the panel
  on the CPU view.
- The breakpoint list is in-session only: not in `config.toml`, not in a save state (gb-rust
  `Watches` doc: *"because a breakpoint describes the person at the keyboard, not the machine"*,
  `debugger.rs:466`).

### 3.3 Determinism

The debugger never writes the machine and never performs a bus read: every byte comes from a side-effect-free
`peek` or a borrowed array. Stepping by instructions must give exactly the frames `run_frame` gives, because
both run `Cpu::step` and finish a frame with the same bookkeeping. Proof:
`instruction_steps_equal_run_frame` — 300 frames by `run_frame` and 300 frames by `step_instruction` until
each frame completes, on a synthesized cartridge, same checksum after every frame; and
`peek_has_no_side_effects` — `peek` every address of `$00:0000-$00:FFFF` and `$7E:0000-$7F:FFFF` between two
frames, then compare the encoded state and the next frame's checksum with a machine that was not peeked.
Movies (13) and rewind (11) are unaffected: a breakpoint pauses, and a paused frame is not a frame.
The instruction trace (§3.6) also only reads, and `trace_does_not_change_the_checksum_*` in
`tests/debugger.rs` proves a traced frame is the frame the game would have run untraced.

### 3.4 Where it lives, and the frozen surface — changed deliberately

- NEW `src/debugger.rs` (pure: views, formatting, key machine, disassembler); `src/bus.rs` gains
  `Bus::peek(addr: Addr) -> Option<u8>` (WRAM and the cartridge map; `None` for I/O and open bus);
  `src/main.rs` wiring and drawing (the panel rectangle is gb-rust's `panel_rect`, the right 62 % of the
  picture area).
- `src/machine.rs` (**frozen**): one additive method, `pub fn step_instruction(&mut self) -> bool` (true
  when the step completed a frame), and `run_frame` keeps its body but its frame-completion lines
  (`take_frame`, `frames += 1`, the two checksum updates) move into one private `finish_frame` both call.
  Justification: a step that ends a frame must do the identical bookkeeping, and `docs/DESIGN.md` §2.2
  names `run_frame` *"the one place the frame loop lives"* — a second copy outside `machine.rs` would be the
  bug `instruction_steps_equal_run_frame` exists to catch.
- `src/system.rs` (**frozen**): additive methods with default bodies and their delegation lines, gb-rust's
  set (`src/system.rs:365-413`) cut to what §3 uses:
  `fn step_instruction(&mut self) -> bool { false }`, `fn cpu_regs(&self) -> Option<CpuRegs> { None }`,
  `fn peek(&self, addr: u32) -> Option<u8> { None }`, `fn debug_memory(&self, space: Space) -> &[u8] { &[]
  }` (`Space::{Vram, Oam, Cgram, ApuRam}`). The front end holds `Box<dyn System>` (`src/main.rs:239`), so
  the trait is the only way in.
- `src/lib.rs` (**frozen**): one additive line, `pub mod debugger;`.
- `src/addr.rs`, `src/ppu/regs.rs`: no change.

### 3.5 Front end

- **Key:** `F3` opens and closes the panel (gb-rust's key; free in snes-rust, `docs/DESIGN.md` §10.5:
  *"`F2`, `F3`, `F4`, `F8`, `F9` and `H` stay free"*). Refused while the drawer is open, always allowed to
  close (gb-rust `Debugger::toggle`). Inside the panel: `Tab`, `Space`, `N`, `B`, `D`, `G`, hex digits,
  `Enter`, `Backspace`, `Esc` (cancel the address, then close), arrows, `PgUp/PgDn` — gb-rust's list
  (`src/main.rs:2704-2737`) — plus `T` for the instruction trace and `S` for the RAM search (#48). The
  panel owns those keys, so none reaches the pad.
- **Holding the machine:** while the panel is open the game is held, and `Space`/`N` step it; closing the
  panel resumes only what the panel stopped (gb-rust: *"closing it resumes only what it stopped and never a
  `P` the player pressed first"*).
- **Menu:** `Game > Debugger (F3)` — an action row that closes the drawer and opens the panel.
- **Bar:** `DEBUG` after the title while the panel is open; `BRK n` while `n` breakpoints are armed;
  `TRACE` while a trace runs, `TRACE FULL` once its file has reached its cap (§3.6); a hit
  is the notice `breakpoint $00:8123` (gb-rust's wording, `main.rs:1649`).
- **Config:** none — the panel is in-session.

### 3.6 The instruction trace (#48)

- `T` starts and stops a trace. Every instruction the panel steps (`Space`, `N`) and every instruction
  of a frame the game runs is recorded as one line — `$8000 E8  INX  A=00 X=01 f=nv fr 12`
  (`app/tendyemu/src/trace.rs`'s `line`). A traced frame therefore runs one `Cpu::step` at a time
  (§3.2's trade), which is why hardcore mode (#52) refuses a trace.
- The **Trace** tab shows the newest `TRACE_ROWS` (40) records, oldest first — one fewer while the cap
  row below shows. An empty trace says `trace on - step or run to record`, or `trace off - T starts one`.
- The ring keeps `CAPACITY` (512) records and drops the oldest. The trace also writes `trace.log` beside
  the config, recreated at each start; that file stops at `FILE_CAP` (128 KiB) on a whole-line boundary,
  and the tab then adds `file stopped at 128 KiB, the ring keeps recording` because the ring records on
  without it.
- A running trace takes every instruction through the stepping path, so the bar says `TRACE FULL` once the
  file is capped (§3.5), and stopping says `trace off, N line(s) recorded, file stopped at 128 KiB`. The
  count `N` is every record taken, not only those the file kept.
- The trace outlives the panel: closing `F3` leaves it recording. `T` stops it, opening another game
  clears it, and hardcore mode stops it (#52). It is not in `config.toml` and not in a save state.
- It only reads: records are built from the side-effect-free `debug_cpu` and `debug_disasm`, so a traced
  frame is the frame the game would have run untraced (§3.3).

## 4. What we do not build

- Not a hex editor: no memory writes, no register writes (`Q1`).
- No read/write (data) breakpoints, no conditional breakpoints, no step-over/step-out, no call stack.
- No SPC700 debugger (APU RAM is viewable as bytes; the SPC trace tool `tests/spc_trace.rs` stays the APU's
  instrument).
- No tile, tile-map or sprite pictures (gb-rust's three PPU views); no symbol files; no
  `--trace-pc`-style command-line flags (`SPEC.md` §3 promises none) — §3.6's panel trace and its
  `trace.log` are the trace this front end offers.
- No coprocessor registers (01-08 own their chips).

## 5. Acceptance

1. `cargo test --release` green, including §6; fmt and clippy clean.
2. `instruction_steps_equal_run_frame` and `peek_has_no_side_effects` pass.
3. A breakpoint at a synthesized image's loop address stops with `PB:PC` equal to it, the instruction not
   yet executed; `Space` executes it; the breakpoint fires again on the next pass
   (`breakpoint_stops_before_the_instruction`, `breakpoint_refires_next_pass`).
4. `disassembly_widths_follow_m_and_x`: `LDA #` is 2 bytes with `m=1` and 3 with `m=0`; `LDX #` the same
   by `x`.
5. `io_bytes_read_as_dashes`: the Memory view shows `--` at `$00:2139` and `$00:4016` and the VRAM address
   does not move.
6. **Population: no row changes.** The headless path never builds a debugger; `--frames` with no
   breakpoints runs the unchanged `run_frame` (`headless_has_no_debugger`). The `finish_frame` refactor is
   proved by the full sweep producing the same checksum on every row; the implementer reports the sweep's
   diff (expected empty).
7. Live check: `F3` over a running game — the panel opens, the game holds; `Space` moves `PC`; `B` on the
   current `PC`, close, play — the game stops with the notice.

## 6. Tests to write

`src/debugger.rs` unit tests (pure): `tab_cycles_six_views`, `goto_parses_six_hex_digits`,
`watch_toggle_and_limit`, `disassembly_widths_follow_m_and_x`, `disassembly_marks_lines_after_rep_sep`,
`register_header_format`. `tests/debugger.rs`: `instruction_steps_equal_run_frame`,
`peek_has_no_side_effects`, `io_bytes_read_as_dashes`, `breakpoint_stops_before_the_instruction`,
`breakpoint_refires_next_pass`, `headless_has_no_debugger`. `tests/front_end.rs`:
`panel_keys_do_not_reach_the_pad`, `panel_refused_while_drawer_open`.

## 7. Risks and open questions for the owner

- **Q1. Memory editing.** Default: read-only. An edit is a write the movie (13) and the checksum cannot
  explain; if wanted, it belongs with cheats (12)' PAR WRAM writes, which apply at a defined moment.
- **Q2. PPU pictures.** gb-rust has tile/map/sprite views; SNES ones (2/4/8 bpp, eight BG modes) are a
  separate, larger piece. Default: not in this issue.
- **Risk:** the `finish_frame` refactor touches the one frame loop in the crate; acceptance 6's sweep is the
  guard.
- **Risk:** breakpoint frames run ~one `Cpu::step` call per instruction through the trait, slower than
  `run_frame`; only while breakpoints are armed or a trace is on (gb-rust measured the same trade).

Size: L
Depends on: none
