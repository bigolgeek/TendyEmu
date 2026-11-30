# 10. Controller ports: the second joypad, the multitap, the mouse and the Super Scope

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md` and `docs/SGB-SOUND.md` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** none to build; its state round-trip tests wait for the v1 save-state defect (§7) · **Size:** L
**Library rows:** 0 refused — no row is refused for this. The library holds titles that *use* these
devices (fullsnes lists them; the sweep measures the rows and `baselines/pins.toml` holds the pins): mouse — Mario Paint,
ACME Animation Factory, For playing/SimAnt, Civilization,
Wolfenstein 3D, Lemmings 2 - The Tribes; Super Scope — Super NES Super Scope 6,
Battle Clash, Yoshi's Safari, T2 - The Arcade Game,
Tin Star, Bazooka Blitzkrieg, Operation Thunderbolt; multitap — the
`Super Bomberman` rows. **No row may change**: the sweep runs with the default ports (pad, nothing),
which is v1's machine (§5).

## 1. Why

`SPEC.md` §3, out of scope for v1: *"Super Scope, mouse, multitap and the second joypad port"*, and the
v2 order line names it: *"… interlace, second pad, rewind, TAS."*

v1 has one pad. `src/joypad.rs`'s module comment: *"v1 has one pad (gameport 1) and no multitap, so
ports 2-4 answer "nothing connected""*; `begin_auto_read` writes `0` into `shift[1..=3]`, and the trait
says so in its doc line: *"Seventeen methods, no link, no second pad"* (`src/system.rs`).

## 2. What the hardware does

**Two ports, two data lines each.** fullsnes "SNES Controllers I/O Ports - Automatic Reading": *"4218h/4219h
- JOY1L/JOY1H - Joypad 1 (gameport 1, pin 4)"*, *"421Ah/421Bh - JOY2 … (gameport 2, pin 4)"*, *"421Ch/421Dh
- JOY3 … (gameport 1, pin 5)"*, *"421Eh/421Fh - JOY4 … (gameport 2, pin 5)"*, and *"the SNES will read 16
bits from each of the 4 controller port data lines into registers $4218-f. This begins between H=32.5 and
H=95.5 of the first V-Blank scanline, and ends 4224 master cycles later."* (v1 already models the window,
`src/joypad.rs` `AUTO_READ_TICKS`.)

**Manual reading.** fullsnes "SNES Controllers I/O Ports - Manual Reading": `$4016` read bit 1 is
*"gameport 1, pin 5 (JOY3)"*, bit 0 *"gameport 1, pin 4 (JOY1)"*; `$4017` bits 4-2 are *"connected to GND
(always 1=LOW)"*, bit 1 *"gameport 2, pin 5 (JOY4)"*, bit 0 *"gameport 2, pin 4 (JOY2)"*; *"Reading from
this register automatically generates a clock pulse"* on that port. fullsnes "SNES Unpredictable Things":
*"4016h FCh JOYA Bit7-2 are open bus"*, *"4017h E0h JOYB Bit7-5 are open bus"*. `$4201` (WRIO) bit 7 is
*"Joypad 2 Pin 6 / PPU Lightgun input"*, bit 6 *"Joypad 1 Pin 6"*; `$4213` reads them back.

**IDs.** fullsnes "SNES Controllers Hardware ID Codes": 13th-16th bits `0000` with 17th-24th `11111111`
is *"Normal Joypad"*; `0000.00000000` is *"No controller connected"*; `0001` is *"Mouse"*; `1111` is
*"Nintendo Super Scope"*. snes.nesdev.org "Controller reading" (cited by `src/joypad.rs`): *"If no
controller is connected to a port all bits should read as 0."*

**Mouse.** fullsnes "SNES Controllers Mouse (Two-button Mouse)": 32 bits — 1st-8th *"Unused (always
0=High)"*, 9th *"Right Button"*, 10th *"Left Button"*, 11th-12th sensitivity (*"0=slow, 1=normal,
2=fast"*), 13th-16th ID `0001`, 17th *"Vertical Direction (0=High=Down, 1=Low=Up)"*, 18th-24th a 7-bit
vertical offset, 25th *"Horizontal Direction (0=High=Right, 1=Low=Left)"*, 26th-32nd a 7-bit horizontal
offset, *"33th and up Padding (always 1=Low)"*. *"After reading, the 7bit offsets are automatically reset
to zero (whilst the direction bits do reportedly stay unchanged unless/until the mouse is moved in
opposite direction)."* Sensitivity changes by a clock pulse while the strobe is high: *"[4016h]=01h ;set
STB=1 / dummy=[4016h+n] ;issue CLK pulse while STB=1 <-- increments the value, or wraps from 2 to 0"*.
*"The mouse can be connected to Controller Port 1 or 2. Default seems to be Port 1 for most games …
Mario Paint accepts it ONLY in Port 1"*. snes.nesdev.org "Mouse" agrees on the four-byte layout and adds
*"After the fourth byte, subsequent bits will read as all 1"*.

**Multitap (MP5).** fullsnes "SNES Controllers Multiplayer 5 (MP5)": it *"plugs into one Controller Port
on the SNES (typically Port 2), and has 4 ports"*; reading: strobe, *"read any number of bits from
[4017h].Bit0/Bit1 ;-read Player 2/3 data / [4201h].Bit7=0 ;-select Player 4/5 / read any number of bits
from [4017h].Bit0/Bit1 ;-read Player 4/5 data / [4201h].Bit7=1"*; with auto-read *"Player 3 data will
obviously show up in "JOY4" register, not in "JOY3" register"*. Detection: *"[4016h].Bit0=1 ;-strobe on
(force MP5 Bit1=1) / read 8 bits from [4016h+n].Bit1 to byte A / [4016h].Bit0=0 / read 8 bits … to byte
B / if A=FFh and B<>FFh then MP5=present"*, and *"If there's no MP5 connected, then A and B will be
typically 00h"*. snes.nesdev.org "Multitap": *"The multitap reports extend the report of each controller
with 1 extra bit indicating whether a controller is connected (1) or not (0)"*, and *"The SNES
Development Manual forbids using a Mouse, SuperScope, or a second multitap"* on it.

**Super Scope.** fullsnes "SNES Controllers SuperScope (Lightgun)": bits — 1st *"Fire Button"*, 2nd
*"Cursor Button"*, 3rd *"Turbo Switch"*, 4th *"Pause Button"*, 5th-6th *"Extra ID Bits (always 0=High)"*, 7th
*"Offscreen"*, 8th *"Noise"*, 9th-12th *"(always 1=Low)"*, 13th-16th *"ID Bits (always 1=Low=One)
(0Fh)"*. *"In normal mode, the Fire bit operates like Pause: it is on for only one strobe. In turbo mode,
it remains set as long as the button is held down."* *"When Fire or Cursor is set, IOBit is set to 0 when
the gun sees the TV's electron gun … if the SNES also leaves it one (bit7 of 4201h), the PPU Counters will
be latched at that point"*, and *"it will only function properly when plugged into Port 2."* fullsnes "SNES
PPU Timers and Status": latching happens on *"Lightgun High-to-Low transition (Pin6 of 2nd Controller
connector)"*, *"only if WRIO.Bit7 is (or was) set"*, setting `213Fh.Bit6`; *"Super Scope X=OPHCNT-40,
Y=OPVCT-1"*. fullsnes "SNES Timing H/V Events": *"a superscope pointing at pixel (X, Y) on the screen
will latch approximately dot X+40 on scanline Y+1."* snes.nesdev.org "Super Scope": *"needs to be plugged
into the Second Controller Port"*, *"It sends its data on the First Data line, and the Second one is
disconnected."*

**The 7th and 8th bits: the sources agree, and no decision is needed.** fullsnes's list is in serial
order: 7th *"Offscreen"*, 8th *"Noise"*. snes.nesdev.org's register diagram is in bit order, and its
legend puts *"Null Flag"* on report bit 9 (the `n` of `FCTP 00nN`) and *"Noise Flag"* on report bit
8 (the `N`). The Fire button is report bit 15 and snes.nesdev.org "Super Scope": *"the Fire Button will
be sent first"*, so serial 7th = report bit 9 = offscreen (nesdev's "null") and serial 8th = report
bit 8 = noise: one layout, not two readings of it. `scope_bit_9_offscreen_bit_8_noise` pins the layout;
the live check is `Super NES Super Scope 6` with the pointer off the picture showing its own "off
screen" message, not its "noise" one.

`UNVERIFIED:` how many frames after a trigger the gun latches, and whether it latches every frame while
held. snes.nesdev.org describes an IR command then *"For the next 85ms (or about 5 frames)"* of light
pulses and a latch *"When the LED has been activated 6 times"*. **Decision:** while Fire or Cursor is
held and the pointer is on the picture, the latch fires once per frame at line `Y+1`, dot `X+40`.
Test that settles it: Super Scope 6's calibration screen must report the pointer where it was aimed;
`scope_latches_at_x_plus_40_y_plus_1` pins the decision.

`UNVERIFIED:` the pin-5 data bit with nothing attached. v1 returns `1` in `$4016`/`$4017` bit 1
(`src/joypad.rs:131`, `:145`); fullsnes's MP5 text says such a port reads `00h`. **Decision:** follow the
source — bit 1 is the attached device's pin-5 line, `0` when it has none. `$4017` bits 4-2 read `1`
(fullsnes, above; v1 reads them as 0). Test: `empty_pin5_reads_zero`; the sweep (§5) is what shows
whether any title cared.

## 3. What we build

### 3.1 The machine

- `src/joypad.rs`: `Joypad` becomes two **ports**, each holding a `Device`:
  `None | Pad | Multitap | Mouse | Scope`. Each device is a shift register with the bit layouts of §2:
  a pad 16 bits then 1s; a mouse 32 bits then 1s, with its sensitivity counter and accumulated motion;
  a scope 16 bits then 1s; a multitap selects pads 2/3 or 4/5 from WRIO bit 7 and drives both data lines,
  with the 17th "connected" bit. Strobe, clock-on-read and the auto-read window are v1's, run per port.
- `Joypad::pressed` stays and keeps meaning port 1's pad, so `Machine::buttons`/`set_buttons`
  (`src/machine.rs`) keep compiling and v1's tests keep their meaning.
- `Bus`: the scope's latch is a PPU event — when the PPU reaches line `Y+1`, dot `X+40` in a frame in
  which the scope fires and WRIO bit 7 is set, it calls `Ppu::latch_hv` (the function `$2137` already
  uses, `src/bus.rs:962-966`) and sets the latch flag.
- **Host input, once per frame:** `pub struct Input { pads: [Buttons; 5], mouse: MouseInput { dx: i32,
  dy: i32, left: bool, right: bool }, scope: ScopeInput { x: i16, y: i16, on_picture: bool, fire: bool,
  cursor: bool, turbo: bool, pause: bool } }` in `src/joypad.rs`. Mouse motion accumulates into the
  device and is clamped to 7 bits per read; a read clears it (§2).

### 3.2 Determinism

The machine sees host input only through `Input`, set before `run_frame`, exactly as v1's
`set_buttons` (`src/main.rs` sets it once per frame). A mouse's motion is a per-frame delta, not a
position sampled mid-frame, so the same `Input` sequence gives the same frames. The port devices, the
mouse's accumulator and sensitivity, the multitap's select line and the scope's held/turbo state are
**machine state**: they enter `encode_state` and `STATE_VERSION` bumps. Rewind (11), run-ahead (16) and
TAS (13) replay `Input`, not keys; 13's movie stores the whole `Input` per frame and the port devices in
its header. Proofs: `two_runs_with_the_same_input_agree` (a scripted 600-frame `Input` list, mouse and
multitap included, run twice, same checksum) and `state_round_trip_keeps_mouse_motion`.

### 3.3 Frozen surface — this issue changes it, deliberately

- `src/system.rs`: **one additive method** with a default body, `fn set_input(&mut self, input:
  &Input) { self.set_buttons(input.pads[0]) }`, and **one** for the port devices, `fn set_ports(&mut
  self, p1: DeviceKind, p2: DeviceKind) {}`; `impl System for Machine` gains the two delegation lines.
  The trait doc line "no second pad" changes. Justification: the front end reaches the machine only
  through `Box<dyn System>` (`src/main.rs:239`), and `docs/DESIGN.md` §2.8 says v2 *"lands them as
  additions with a default body where possible"*.
- `Joypad`'s field list is in `docs/DESIGN.md` §2.8, the frozen shared types; changing it is a §13
  amendment, stated here. `src/joypad.rs` is not one of the five frozen files.
- `src/lib.rs`, `src/machine.rs`, `src/addr.rs`, `src/ppu/regs.rs`: no change.

### 3.4 Front end

- **Config:** NEW `port1 = "pad" | "mouse" | "none"` (default `pad`) and `port2 = "none" | "pad" |
  "multitap" | "mouse" | "scope"` (default `none` — v1's machine). Written only when not default.
- **Menu:** `Input > PORTS` heading with `Port 1 < pad | mouse | none >` and `Port 2 < none | pad |
  multitap | mouse | Super Scope >`. They apply at the next frame boundary (a real port is hot-plugged);
  while a movie records or plays they are `(locked)`, as `docs/spec-menu-status-bar.md` A7.18 locks rows
  that change what the machine does.
- **Players 2-5:** XInput slots 1-3 drive pads 2-4 (`src/gamepad.rs`'s `PadPoll` has four slots, `skip:
  [u8; 4]`; v1 polls slot 0 only, `src/main.rs:641`). The keyboard keeps driving player 1. Player 5 has
  no default source; NEW keys-file lines `p2.<button> = <key>` … `p5.<button> = <key>` bind keyboard keys
  to players 2-5 (the existing `button = key` format, `src/keys.rs`). No REBIND rows for players 2-5 in
  v2 (the keys file covers it).
- **Mouse:** while the drawer is closed and a port holds a mouse, the host mouse is grabbed
  (`macroquad::input::set_cursor_grab`) and hidden; motion is the per-frame delta; left/right buttons are
  the mouse's. `F11`/`Esc` open the drawer and release the grab (the drawer owns the mouse while open,
  as today, `src/main.rs:679`).
- **Super Scope:** the host pointer aims; `display::picture_pixel` (`src/display.rs:78`, already the
  "picture pixel under a mouse position") turns it into `(x, y)`; left button = Fire, right = Cursor,
  `T` toggles Turbo, `Space` = Pause. Off the picture → `on_picture = false`. A crosshair is drawn at the
  pointer while the drawer is closed.
- **Bar:** after the title, the port-2 device as a word when it is not `none`: `P2`, `MTAP`, `MOUSE`,
  `SCOPE`, and `MOUSE` for port 1 when it holds one. Same `Word` machinery gb-rust uses for its cable
  word (`src/status_bar.rs`, `link_word`).

## 4. What we do not build

- Konami Justifier, M.A.C.S., Twin Tap, NTT Data pad, X-Band keyboard and the other fullsnes devices —
  `SPEC.md` §3 names four.
- Two multitaps, or a mouse/scope on a multitap (snes.nesdev.org: the manual *"forbids"* it).
- The Hyperkin mouse's read-timing quirks (snes.nesdev.org "Mouse", *"Hyper Click"*).
- Mouse acceleration curves for the "normal"/"fast" sensitivities: the device returns raw motion at
  every setting (`UNVERIFIED:` fullsnes says *"exponential -?- levels"* without the table; test that
  settles it: a hardware capture of the offsets at each setting; until then `mouse_sensitivity_cycles`
  pins only the 0-1-2-0 counter).
- **Not in v2: the link cable.** No title in the library uses one, `SPEC.md` §3 names it only as
  *"link cable"*, and no permitted source documents a SNES-to-SNES link: the cached fullsnes has no
  section on one (a search for "link cable" finds nothing) and snes.nesdev.org has no page. A spec
  written from sources we are allowed to read cannot say what the wire carries, so this issue — the only
  one that owns the controller ports a cable would plug into — records it as not in v2. If the owner wants
  it, it needs a source first.
- **Not here: SGB-equivalent extras** — those are specified in `08-sgb.md` (the chips lane's file), which
  owns the Super Game Boy.

## 5. Acceptance

1. `cargo test --release` green, including §6.
2. **Population:** the full sweep with default ports gives every pinned row in `baselines/pins.toml` the same
   checksum and colour count, **except** rows that read `$4016`/`$4017` bit 1 or `$4017` bits 4-2 (the
   empty-pin change, §2). Every row that moves is listed in the implementer's report with old and new
   values and the first differing frame; no verdict gets worse.
3. Hand-built image reading JOY1-JOY4 by auto-read with `port2 = pad`: `$421A` returns pad 2's bits
   (`second_pad_reads_in_joy2`).
4. Multitap: the fullsnes detection sequence yields `A = $FF`, `B ≠ $FF`; pads 2/3 appear in JOY2/JOY4;
   with WRIO bit 7 = 0 a manual read returns pads 4/5; each report's 17th bit is 1 for a connected pad
   (`multitap_detect_and_read`).
5. Mouse: the 32-bit report matches §2 for a scripted motion; the offsets read zero on the next read;
   sensitivity cycles 0, 1, 2, 0 (`mouse_report_layout`, `mouse_offsets_clear_on_read`,
   `mouse_sensitivity_cycles`).
6. Scope: aiming at picture pixel (100, 50) with Fire held latches `OPHCT = 140`, `OPVCT = 51`, sets
   `$213F` bit 6, and only when WRIO bit 7 is set (`scope_latches_at_x_plus_40_y_plus_1`,
   `scope_needs_wrio_bit7`).
7. Live check: `Mario Paint` with `port1 = "mouse"` draws with the host mouse; `Super NES Super Scope 6`
   with `port2 = "scope"` hits its calibration target. (Owner's eye; no pinned value.)
8. `config.toml` from `331da81` loads unchanged; default file has no `port1`/`port2` line.

## 6. Tests to write

`tests/joypad.rs`: `second_pad_reads_in_joy2`, `second_pad_manual_read_on_4017`, `empty_pin5_reads_zero`,
`joyb_bits_4_to_2_read_one`, `multitap_detect_and_read`, `multitap_17th_bit_is_connected`,
`mouse_report_layout`, `mouse_offsets_clear_on_read`, `mouse_motion_clamps_to_7_bits`,
`mouse_sensitivity_cycles`, `scope_report_layout`, `scope_fire_is_one_strobe_unless_turbo`,
`scope_bit_9_offscreen_bit_8_noise`, `scope_latches_at_x_plus_40_y_plus_1`, `scope_needs_wrio_bit7`,
`two_runs_with_the_same_input_agree`. `tests/state.rs`: `state_round_trip_keeps_mouse_motion`,
`state_round_trip_keeps_multitap_select`. `tests/config.rs`: `port_keys_round_trip`,
`default_config_has_no_port_lines`. `tests/front_end.rs`: `players_2_to_4_come_from_xinput_slots_1_to_3`,
`keys_file_binds_player_5`.

## 7. Risks and open questions for the owner

- **Q1. The empty-pin bits.** Following fullsnes changes what v1 returns for `$4016`/`$4017` bit 1 and
  `$4017` bits 4-2 with nothing plugged in. Default: follow the source and let the sweep show any moved
  row. Alternative: keep v1's values when the port is empty.
- **Q2. Port rows live or reset.** Default live (hot-plug), locked during a movie.
- **Q3. Player 5.** Keys-file only by default; there is no fifth XInput slot.
- **Q4. Mouse grab.** Grabbing the pointer can surprise a user; the bar's `MOUSE` word and the
  `F11`/`Esc` release are the mitigation.
- **Risk:** `display::picture_pixel` must use the picture area that `09` makes frame-size dependent; if 09
  lands first, aim at the frame's own pixel grid divided back to 256-wide coordinates (OBJ and gun
  coordinates are full pixels — fullsnes "Hires Notes").
- **Risk:** frozen-surface lines (§3.3) land once on `main`, by the maintainer, before the branch.
- **Prerequisite for two tests: the v1 save state.** `Machine::encode_state` (`src/machine.rs:142`)
  writes only `frames`, `checksum` and `last_frame_checksum`; measured on `29e62c9`, `cargo test --release
  --test state -- --ignored` fails `every_device_round_trips` (`tests/state.rs:284`). The port devices'
  state goes into `Joypad::save_state`, but `state_round_trip_keeps_mouse_motion` and
  `state_round_trip_keeps_multitap_select` cannot pass until `encode_state` calls it — a frozen-file fix
  the maintainer owns, not part of this issue.

Size: L
Depends on: none to build; the two state round-trip tests wait for the v1 save-state defect
