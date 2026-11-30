# 08. Super Game Boy: the ICD2 bridge and a Game Boy core

> **Written for snes-rust** before the merge into TendyEmu; module and crate names refer to that
> layout (snes-rust `src/…` ≈ TendyEmu `crates/tendy-snes/src/…`), with two corrections: `src/apu/…`
> is `crates/tendy-spc/src/…`, because the SPC700 and the DSP are a crate of their own
> (`crates/tendy-snes/src/apu/` re-exports them on the old paths), and the front end
> (`src/main.rs`, `src/menu.rs`, `src/config.rs`, …) is `app/tendyemu/src/…`. Citations of
> `SPEC.md`, `docs/DESIGN.md`, `docs/COMPAT-snes.md`, `docs/spec-menu-status-bar.md`,
> `docs/reuse-map.md`, `docs/SGB-SOUND.md` and `jobs/…` name snes-rust's documents, not this
> repository's; their section numbers are snes-rust's.

**Status:** spec, v2 · **Depends on:** #01 · **Size:** XL
**Library rows:** 1 refused / 0 phase — Super Game Boy — $FFD6 = $E3 — today: refused: SGB, not in v1 ($FFD6 = $E3)

Words used below, because the sources use one of them for two things:

- **the BIOS** — the SNES program in the cartridge image (the library row). It runs on the S-CPU. It
  decodes the command packets, draws the border, applies the colours, drives the sound chip. (Pan Docs
  calls it "The SGB BIOS, the program running on the SNES".)
- **the boot ROM** — the 256-byte program inside the Game Boy CPU chip that runs first. fullsnes
  "SGB Port 7000h-700Fh - 16-byte Command Packet (R)" calls it "the SGB BIOS (that in the SGB CPU chip)". It is **not** in the image.
- **the ICD2** — the 44-pin bridge chip between the two.
- **the GB core** — a Game Boy (CPU, video, audio, timer, joypad, cartridge mapper) that we host inside
  the SNES machine, taken from the sibling project `gb-rust`.
- **the GB cartridge** — the Game Boy game the user inserts in the top of the Super Game Boy.

**Sources, and the permission for them.** fullsnes and snes.nesdev.org are the default hardware
sources (`jobs/V2/README.md`). The Game Boy side of this bridge is not described there, so the
Game-Boy-side facts below — the command-packet transfer and its 4-VBlank wait, the tile format, joypad
polarity, the boot ROM's power-up sequence and header transfer, and the master-clock chain — rest on
**Pan Docs** (<https://gbdev.io/pandocs/>). Pan Docs documents the peripheral's own protocol, which the
README's documentation rule permits on the same footing as fullsnes for this issue (coordinator's
ruling, 2026-11-29); every Pan Docs quote below is verbatim and page-named, and if the ruling is
reversed only the citations change, not the code.

## 1. Why

The library holds one Super Game Boy image, and v1 refuses it by name. The image is only the SNES half:
all it does is talk to the ICD2 ports. To make it do anything the machine needs the other half — the ICD2
register file and a Game Boy that runs, at the right speed, from the SNES master clock, whose picture
the S-CPU can DMA out, whose packets the S-CPU can read, and whose controller the S-CPU feeds.

The sibling `gb-rust` already emulates "SGB features" from the Game Boy side at a high level (it never
runs the SNES program). That work is **not** reused here: the real BIOS on our real S-CPU does every
packet command — palettes, attributes, border, multiplayer, sound, JUMP — so the host only has to
provide the hardware the BIOS talks to. What is reused is `gb-rust`'s Game Boy core.

## 2. What the hardware does

### 2.1 What is in the cartridge

fullsnes "SNES Cart Super Gameboy": "The SGB cartridge contains a fully featured gameboy (with CPU, Video
& Audio controllers), but without LCD screen and without joypad buttons." The chip list is
fullsnes "SNES Cart Super Gameboy": "SGB CPU - 80pin - Super Gameboy CPU/Video/Audio Chip",
"ICD2-R (or ICD2-N) - 44pin - Super Gameboy SGB-to-SNES Interface Chip" and "Plus VRAM/WRAM for SGB CPU,
plus SNES SGB BIOS, plus CIC chip." Pan Docs "SGB Description" (https://gbdev.io/pandocs/SGB_Functions.html):
"It also has a bridge circuit, the ICD2, to translate joypad input, video signal, and control packets
between the SNES and GB". The two directions: fullsnes "SNES Cart Super Gameboy": "The 4-grayshade
160x144 pixel video signal is forwarded to SNES VRAM and shown on TV Set, and in the other direction, the
SNES joypad data is forwarded to SGB CPU."

The header byte: fullsnes "Chipset (ROM/RAM information on cart) (FFD6h) (and some subclassed via
FFBFh)": "E3h ROM+Super Gameboy (SGB)". The Game Boy's own VRAM and WRAM are separate chips on the Super
Game Boy board (the quote above), so they are not S-CPU memory and never appear in the S-CPU address map.

UNVERIFIED: that the library image is LoROM with 256 KiB and no cartridge RAM. The owner's own
measurement of their file (the sibling's `docs/SGB-SOUND.md` §0) says so; it is not a public source.
Test: `Cartridge::new` on the image reports `Board::LoRom`, a 256 KiB padded ROM and no RAM — the sweep
already prints the board; the implementer reports it.

### 2.2 Where the ICD2 sits in the S-CPU map

fullsnes "Expansion Overview": "6000h-7FFFh SGB Super Gameboy I/O Ports". The system area is
fullsnes "SNES Memory Map": "00h-3Fh:0000h-7FFFh System Area (8K WRAM, I/O Ports, Expansion)" and the
same at banks $80-$BF. The decode is fullsnes "SGB I/O Map (ICD2-R)": "The ICD2 chips decodes only
A0-A3,A11-A15,A22 (so above is mirrored to various addresses at xx6xxN/xx7xxN)." That is: the low four
address bits pick the register, A11-A15 pick the group ($6000-$67FF, $6800-$6FFF, $7000-$77FF,
$7800-$7FFF), A4-A10 are ignored (so $6010 is $6000), and A22 takes part in the decode.
UNVERIFIED: whether the ICD2 answers when A22 = 1 (banks $40-$7F and $C0-$FF). fullsnes says A22 is
decoded, not to which level. The design answers only in banks $00-$3F and $80-$BF, which is where the
S-CPU's system area is (`Bus::read_system_or_rom` is what reaches `cart.read` for $6000-$7FFF today).
Test: record every S-CPU access to $6000-$7FFF made by the BIOS image in 600 frames (the method of the
sibling's JOB-128 trace); if all are in banks $00-$3F/$80-$BF the question never arises.

### 2.3 The register file, every port as fullsnes gives it

The map, fullsnes "SGB I/O Map (ICD2-R)":

| S-CPU address | fullsnes line |
|---|---|
| $6000 | "6000 R LCD Character Row and Buffer Write-Row" |
| $6001 | "6001 W Character Buffer Read Row Select" |
| $6002 | "6002 R 16-Byte Packet Available Flag" |
| $6003 | "6003 W Reset/Multiplayer/Speed Control" |
| $6004-$6007 | "6004-6007 W Controller Data for Player 1-4" |
| $6008-$600E | "6008-600E - Unused (Open Bus, or mirror of 600Fh on some chips)" |
| $600F | "600F R Chip Version (21h or 61h)" |
| $6800-$680F | "6800-680F - Unused (Open Bus)" |
| $7000-$700F | "7000-700F R 16-byte command packet (addr 7000..700F)" |
| $7800 | "7800 R Character Buffer Data (320 bytes of currently selected row)" |
| $7801-$780F | "7801-780F R Unused (Mirrors of 7800h, not Open Bus)" |

**$6000 (R).** fullsnes "SGB Port 6000h - LCD Character Row and Buffer Write-Row (R)": "7-3 Current
Character Row on Gameboy LCD (0..11h) (11h=Last Row, or Vblank)", "2 Seems to be always zero" and
"1-0 Current Character Row WRITE Buffer Number (0..3)". The LCD is 144 lines = 18 character rows of 8
lines, rows $00-$11; $11 is both "last row" and "vblank".

**$6001 (W).** fullsnes "SGB Port 6001h - Character Buffer Read Row Select (W)": "7-2 Unknown/unused
(should be zero)" and "1-0 Select Character Row READ Buffer Number (0..3)". "Selects one of the four
buffer rows (for reading via Port 7800h)." and "ie. not the currently written row (which is indicated
in 6000h.Bit1-0)." — only the three older buffers should be selected.

**$6002 (R).** fullsnes "SGB Port 6002h - 16-Byte Packet Available Flag (R)": "7-1 Seems to be always
zero" and "0 New 16-byte Packet Available (0=None, 1=Yes)". "When set, a 16-byte SGB command packet can
be read from 7000h-700Fh; of which, reading 7000h does reset the flag in 6002h."

**$6003 (W).** fullsnes "SGB Port 6003h - Reset/Multiplayer/Speed Control (W)": "7 Reset Gameboy CPU
(0=Reset, 1=Normal)", "6 Unknown/unused (should be zero)", "5-4 num_controllers (0,1,3=One,Two,Four)
(default 0=One Player)", "3-2 Unknown/unused (should be zero)" and "1-0 SGB CPU Speed (0..3 =
5MHz,4MHz,3MHz,2.3MHz) (default 1=4MHz)". The speed text is §2.7.

**$6004-$6007 (W).** fullsnes "SGB Port 6004h-6007h - Controller Data for Player 1-4 (W)": "7 Start
(0=Pressed, 1=Released) 6 Select (0=Pressed, 1=Released) 5 Button B (0=Pressed, 1=Released) 4 Button A
(0=Pressed, 1=Released) 3 Down (0=Pressed, 1=Released) 2 Up (0=Pressed, 1=Released) 1 Left (0=Pressed,
1=Released) 0 Right (0=Pressed, 1=Released)". "Used to forward SNES controller data to the gameboy
Joypad inputs." "6005h-6007h are used only in 2-4 player mode (which can be activated via 6003h;".

**$600F (R).** fullsnes "SGB Port 600Fh - Chip Version (R)": "7-0 ICD2 Chip Version", "21h = ICD2-R
(without company logo on chip package)" and "61h = ICD2-R (with company logo on chip package)". The
design returns $21 (§3.6 says why). UNVERIFIED: which value the BIOS image expects, if it reads the port
at all; test: the access trace of §2.2 lists reads of $600F and the value the BIOS compares against.

**$7000-$700F (R).** fullsnes "SGB Port 7000h-700Fh - 16-byte Command Packet (R)": "7-0 Data" and
"Reading from 7000h (but not from 7001h-700Fh) does reset the flag in 6002h".

**$7800 (R).** fullsnes "SGB Port 7800h - Character Buffer Data (R)": "7-0 Data (320 bytes; from Buffer
Row number selected in Port 6001h)". Details in §2.4.

**Reads of unused and write-only ports.** fullsnes "SGB I/O Map (ICD2-R)": "Reading the Unused registers
(and write-only ones) returns garbage." For chips whose version is $61: "CPU Open Bus values (though,
for some reason, usually with bit3=1)." For chips whose version is $21: "6001h.R, 6004h-6005h.R -->
mirror of 6000h.R", "6003h.R, 6006h-6007h.R --> mirror of 6002h.R" and "6008h-600Eh.R --> mirror of
600Fh.R". For the ICD2-N: "that garbage is: Unknown." Nothing in fullsnes says what a **write** to a
read-only port does; UNVERIFIED, the design ignores it (test: the trace of §2.2 lists writes to ports the
map calls read-only — expected none).

### 2.4 How the Game Boy's LCD becomes tiles the S-CPU can DMA

fullsnes "SGB Port 7800h - Character Buffer Data (R)":

- "This port should be used as fixed DMA source address for transferring 320 bytes (one 160x8 pixel
  character row) to WRAM (and, once when the SNES is in Vblank, the whole 160x144 pixels can be DMAed
  from WRAM to VRAM)."
- "The ICD2 chip does automatically re-arrange the pixel color signals (LD0/LD1) back to 8x8 pixel tiles
  with two bit-planes (ie. to the same format as used in Gameboy and SNES VRAM)."
- "The buffer index (0..511) is reset to 0 upon writing to Port 6001h, and is automatically incremented
  on reading 7800h."
- "When reading more than 320 bytes, indices 320..511 return FFh bytes (black pixels), and, after 512
  bytes, it wraps to index 0 within the same buffer row."

So a character row is 20 tiles of 16 bytes = 320 bytes, in tile format. The format is the Game Boy's:
Pan Docs "Tile Data" (https://gbdev.io/pandocs/Tile_Data.html): "Each tile occupies 16 bytes, where each
line is represented by 2 bytes" and "the first byte specifies the least significant bit of the color ID of
each pixel, and the second byte specifies the most significant bit. In both bytes, bit 7 represents the
leftmost pixel, and bit 0 the rightmost." The value of a pixel is its 0-3 shade on the LCD wires
(LD0 is the low bit, LD1 the high bit), i.e. **after** BGP/OBP0/OBP1 — the same shade `gb-rust`'s PPU
keeps in `Ppu::frame`. That 3 is black agrees with "FFh bytes (black pixels)" above (both bits set).
Order of the 20 tiles in the 320 bytes: left to right, each tile's 16 bytes whole (as "tiles"), which is
what DMAing "one 160x8 pixel character row" into a tile buffer needs; UNVERIFIED that no other order is
used. Test: the integration test of §6 item 6 compares the 320 bytes with the tile bytes the Game Boy
program itself wrote, so a wrong order fails it.

Four buffers, each holding one row, each 512 bytes of index space; $6000 says which buffer is being
written and which row the LCD is on; $6001 selects the buffer $7800 reads. UNVERIFIED (fullsnes does not
say): (a) the dot at which $6000's row field advances, (b) whether the write-buffer number is the row
number mod 4 or a free-running counter that continues over the frame wrap (18 rows is not a multiple of
4), (c) what the ICD2 captures while the LCD is switched off. The design: row field = `min(LY / 8, 17)`;
the buffer number advances by one (mod 4) each time a row finishes; the finished row is readable in
buffer `(number - 1) & 3`; with LCD off, lines of shade 0 (white) are delivered. The measurement that
settles (a) and (b) is the BIOS itself: the trace of §2.2 records every $6000/$6001/$7800 access and its
S-CPU time, and the integration test of §6 item 6 runs a Game Boy test program through the real BIOS
image with both variants of (b) and compares the BIOS's picture; the variant that draws the
Game Boy's picture is the design. No title is consulted.

### 2.5 The 16-byte packet path

The Game Boy side. Pan Docs "Joypad Input" (https://gbdev.io/pandocs/Joypad_Input.html): "Beside for
normal joypad input, SGB games misuse the joypad register to output SGB command packets to the SNES".
Pan Docs "Command Packet Transfers" (https://gbdev.io/pandocs/SGB_Command_Packet.html): "this will reset
and start the ICD2 packet receiving circuit." (writing bits 4 and 5 of $FF00 both to 0 starts it); data
follows least significant bit first, a 0 on bit 4 low meaning bit value 0 and a 0 on bit 5 meaning bit
value 1; "then 16 bytes (128 bits) of data are transferred, the LSB of each byte first"; and then a stop
bit of 0. "These 130 bit periods correspond to at least 2600 M-cycles at the recommended rate." "The GB
program should wait 60 ms (4 frames) between each packet transfer and the next".

The SNES side is §2.3: when a whole packet has arrived, $6002 bit 0 reads 1; the BIOS reads $7000-$700F
(sixteen bytes); the read of $7000 clears the flag. A packet of several commands is several such
packets; counting them is the BIOS's job, not the ICD2's.

UNVERIFIED (fullsnes and Pan Docs do not say): (a) what the ICD2 does if a second packet completes before
the BIOS has read the first — queue, overwrite, or drop; (b) in which order the bytes appear (the design:
byte 0 first, as sent); (c) whether the flag rises at the stop bit or at the 128th data bit. The design:
a single packet slot, the newer packet overwrites, the flag rises at the stop bit. Test: the Game Boy
program of §6 item 5 sends two packets back to back faster than the S-CPU reads; under the 60 ms rule a
real game never does this, so any choice is safe for games, and the unit test only pins the choice.

Of the six packets the boot ROM sends, see §2.9.

### 2.6 Joypad and multiplayer

The BIOS reads the SNES pads and writes the bytes to $6004-$6007 (§2.3, bit 0 = Right ... bit 7 = Start,
0 = pressed). The Game Boy reads them through $FF00 as it would its own buttons: Pan Docs "Joypad Input":
"Note that, rather unconventionally for the Game Boy, a button being pressed is seen as the
corresponding bit being" 0, not 1. The two layouts line up bit for bit with the `gb-rust` `Buttons`
type (bit 0 Right, 1 Left, 2 Up, 3 Down, 4 A, 5 B, 6 Select, 7 Start, 1 = pressed), so the mapping is
`Buttons(!port_byte)` and needs no per-button table.

Several players. fullsnes "SGB Port 6003h - Reset/Multiplayer/Speed Control (W)": "5-4 num_controllers (0,1,3=One,Two,Four)", and the Pan Docs
"Multiplayer Command" page (https://gbdev.io/pandocs/SGB_Command_Multiplayer.html): "The next joypad is
automatically selected when P15 goes from LOW (0) to HIGH (1)" and "which indicate the joypad ID for the
following joypad input"; the same page says to read "First set P14 and P15 both HIGH (deselect both
Buttons and Cursor keys), you can now read the lower 4 bits of" $FF00 (its ID table is not quotable here:
$F player 1, $E player 2, $D player 3, $C player 4). The Game Boy cannot be waited on by the S-CPU, so this
sequencing is the ICD2's: it presents the next controller on each P15 low-to-high edge. UNVERIFIED that
the sequencing is in the ICD2 and not in the BIOS (fullsnes says nothing about it); test: a Game Boy
program of §6 item 7 reads four controllers in a row after the S-CPU wrote $6003 = $91 (two players; $B1 for four) and
different port bytes; the BIOS's own trace of the writes shows whether the BIOS rewrites ports
between reads (if it does, the design is wrong). Players 2-4 need the second joypad and multitap of #10;
until #10 lands the BIOS reads them as not pressed and ports $6005-$6007 hold what the BIOS writes.

### 2.7 The Game Boy's clock in the SGB, and the speed-select bits

fullsnes "SGB Port 6003h - Reset/Multiplayer/Speed Control (W)": "The LSBs select the SGB CPU Speed (the
SNES 21MHz master clock divided by 4,5,7,9)." with the values "(0..3 = 5MHz,4MHz,3MHz,2.3MHz) (default
1=4MHz)". fullsnes "SNES Timing Oscillators": "SGB <master> SNES Master Clock" (the Super Game Boy has
no oscillator of its own); and "SNES Master Clock, <master> = 21.4772700MHz (NTSC), or 21.2813700MHz
(PAL)." Pan Docs "SGB Description": "Because the SGB is synchronized to the SNES CPU, the Game Boy Master
Clock is directly chained to the SNES Master Clock." and "NTSC SGB: 21.477 MHz Master Clock, 4.2955 MHz
GB Master Clock, 2.41% fast". 21 477 272 / 5 = 4 295 454, which is Pan Docs's 4.2955 MHz, so the
divisor applies to the Game Boy's **T-cycle (dot) clock** — the 4.194 304 MHz one of a handheld — and
the default is divisor 5. fullsnes adds: "For the SGB2 it's derived from a separate 20.9MHz oscillator."
and "SGB2 20.9MHz External oscillator (located on PCBs solder-side)"; SGB2 is not in scope (§7).

Consequences, all arithmetic on the two sourced numbers (master 21 477 272, divisor 5):

| $6003 bits 1-0 | divisor | master ticks per GB dot | per GB machine cycle (4 dots) | GB frame (70 224 dots) |
|---|---|---|---|---|
| 0 | 4 | 4 | 16 | 280 896 |
| 1 (default) | 5 | 5 | 20 | 351 120 |
| 2 | 7 | 7 | 28 | 491 568 |
| 3 | 9 | 9 | 36 | 632 016 |

At the default a Game Boy frame is 351 120 master ticks against the SNES frame's 357 368: the Game Boy
produces 1.0178 frames for every SNES frame (61.17 Hz against 60.10 Hz), so the BIOS fetches some
frames and misses others — real behaviour, nothing to hide. The ratio is an integer divisor, so no
fractional accumulator is needed for the CPU clock. fullsnes "SGB Commands": "sgb cpu speed can be changed (unknown
if/how supported by sgb bios)"; fullsnes "SGB Port 6003h - Reset/Multiplayer/Speed Control (W)": "Unknown
if/how/when the SGB BIOS does use this."; the sibling's
measurement (`docs/SGB-SOUND.md` §4, not a public source) says the BIOS writes $6003 as $81 (normal, one
controller, 4 MHz) and $01 (hold the Game Boy in reset); that is UNVERIFIED here, and the test is the
trace of §2.2.

UNVERIFIED: whether the ICD2 re-aligns the Game Boy's clock with the SNES scanline. fullsnes "SNES
Cartridge Slot Pinouts" says of the REFRESH pin: "Used by SGB (maybe to sense SNES hblanks?)" and
"MCK - 21.47727 MHz master clock (used by SGB1 and MarioChip1)". The design: the Game Boy free-runs from
the master clock, with no phase lock to hblank. Test: none available without hardware; the BIOS image
running with a free-running clock and drawing a stable picture is the only evidence.

### 2.8 Game Boy audio

fullsnes "SNES Cart Super Gameboy": "The stereo Gameboy Audio Output is fed to the External Audio Input on
SNES cartridge port, so sound is automatically forwarded to the TV Set, ie. software doesn't need to
process sound data (however, mind that the /MUTE signal of the SNES APU must be released)." Where it
joins: fullsnes "SNES APU Block Diagram": "Note: The Cartridge Audio input is used only by SGB and MSU1."
(the diagram shows the DSP's D/A feeding an analog mixer with the cartridge slot's stereo input) and
fullsnes "SNES Cartridge Slot Pinouts": "SOUND-L/R - Left/Right Analog Audio Input, mixed with APU output
(SGB, MSU1)". The mute: fullsnes "SNES Pinouts Misc Chips": "the /MUTE signal also mutes external sound
inputs like from SGB" (when FLG bit 6 is set).

So: the Game Boy's four-channel audio never goes through the S-DSP, the SPC700 or APU RAM. It is added to
the S-DSP's stereo output after the DSP, and is silenced by the same mute bit. UNVERIFIED: the relative
level of the two (an analog mixer; no gain figure in fullsnes); test: the owner's ear against a recording
of their own Super Game Boy, or an oscilloscope; until then the design adds them at equal full scale and
the level is one named constant (§7).

### 2.9 What the Game Boy boot ROM does (not in the image)

Pan Docs "Power-Up Sequence" (https://gbdev.io/pandocs/Power_Up_Sequence.html): the SGB boot ROM is one
of nine, 256 bytes: "Only forwards logo to SGB BIOS, performs no checks". It sets up the logo in VRAM
and "using packet header bytes $F1, $F3, $F5, $F7, $F9, and $FB, in that order." sends the entire header
by the normal packet procedure. fullsnes "SGB Port 7000h-700Fh - 16-byte Command Packet (R)": "the SGB
BIOS (that in the SGB CPU chip) does transfer six special packets upon Reset; these do contain gameboy
cartridge header bytes 104h..14Fh". The BIOS (on the SNES) then checks them: Pan Docs: "The SGB BIOS, the
program running on the SNES, actually verifies the Nintendo logo and header checksum itself. If either
verification fails, the BIOS itself locks up, repeatedly resetting the SGB CPU within the cartridge."
Pan Docs "Power-Up Sequence" also says the boot ROM "waits for 4 VBlanks after transferring each packet", so
the six packets are about 24 frames apart.

Hence the BIOS **needs** those six packets to proceed. Where they come from is the boot ROM question
(§3.8, §7 Q2). What fullsnes and Pan Docs do **not** say: which of the 76 header bytes
$104-$14F (76 = $4C bytes) go in which of the six packets (a packet has 15 data bytes after its ID, six
packets carry up to 90). UNVERIFIED; test: run the owner's own boot ROM file on the GB core with a test
Game Boy cartridge built in code and print the six 16-byte packets it sends (a local, ignored test;
the file is the owner's, never in the repo). Until that is measured a synthesised substitute (option B,
§3.8) cannot be specified.

UNVERIFIED here: the register file when there is no boot ROM at all. `gb-rust` implements it as
`Cpu::post_boot_sgb`, from the SGB column of the "CPU registers" table on the same Pan Docs page (a table,
so not quotable); test: the capture of this section, read at the first fetch from $0100.

### 2.10 No Game Boy cartridge inserted

Pan Docs "Power-Up Sequence": "Since reads from an absent cartridge usually return $FF". With the boot
ROM present an empty slot makes the boot ROM scroll a black box, send six packets of header bytes read
as $FF, and the BIOS then fails its logo/checksum check and "repeatedly" resets the Game Boy (quote in
§2.9). UNVERIFIED: what the BIOS draws in that state; the library row is exactly this state, since the
row is the BIOS image alone. Test: the sweep's own 600-frame run (§5.2) — the picture it makes, its
checksum and colour count, are the measurement; the implementer reports them to the owner before they
are written down. UNVERIFIED likewise: whether that picture is stable or flickers with the repeated
resets.

## 3. What we build

### 3.1 The shared plumbing (issue #01 builds it; this chip uses it as is)

One enum, not a trait object. `src/cart/chip/mod.rs` holds `pub enum Chip { None, Dsp(..), Sa1(..),
Gsu(..), Sdd1(..), Cx4(..), St010(..), Obc1(..), Sgb(..) }` and `Cartridge` gains `pub chip: Chip`; each
chip is its own file under `src/cart/chip/`. It is an enum because `Bus` and `Cartridge` derive `Clone`
(rewind and run-ahead clone the machine) and a `match` keeps dispatch static. `Chip::None` is every v1
cartridge. This chip is `Chip::Sgb(Box<Sgb>)` — boxed, because the Game Boy's RAM would otherwise make
every `Chip` value that large.

The calls of #01 §3.1a, dispatched by `match`, each given the cartridge's memory through the split
borrow `CartMem { rom, ram, ram_dirty }`: `read(mem, addr, now, open_bus) -> Option<u8>` (`Some` when
the chip decodes the address, `None` falls through to the v1 board decode); `write(mem, addr, value,
now) -> bool` (`true` when the chip took it); `peek(mem, addr) -> Option<u8>` (side-effect-free, for
the debugger); `tick(master_ticks: u32)` (once per `Bus::tick` slice, appended **last** to the fixed fan-out,
after `io.tick`, so v1's device order does not move); `irq() -> bool` (ORed into `Cartridge::irq()`;
this chip never raises it: fullsnes's ICD2 chapter lists no interrupt line; UNVERIFIED that none exists,
test: the access trace of §2.2 shows the BIOS never relies on an IRQ from the cartridge); and `save_state`/`load_state`
(appended after the cartridge's existing rows, preceded by one chip-kind tag byte; a state whose tag
differs from the loaded cartridge's chip is `StateError::BadValue`; `STATE_VERSION` bumps once for this
chip).

The bus holes. `Bus::read_system_or_rom` asks `cart.read` (hence the chip) for $2200-$3FFF and
$4400-$7FFF before answering open bus; `None` keeps open bus. With `Chip::None` every access is
byte-identical to v1. Of those, this chip answers only $6000-$7FFF (§2.2). Writes already fall through to
`cart.write`.

Clocking. The master clock is the only clock. A chip with its own processor keeps an integer accumulator
of master ticks and, in `tick`, runs whole instructions while it has budget; before an S-CPU access to
one of its ports the chip is caught up to the current master time, so the S-CPU never reads a stale
port. No threads, no floats, no wall clock (DESIGN §3.9). Bus cost: the chip may answer `access_ticks`
for its own regions (`Option<u32>`); this chip answers `None` — v1's table — because no source gives
the ICD2 a speed (UNVERIFIED, test: none without hardware).

The refusal, inverted. `Chipset::is_supported()` gains `Chipset::Sgb` in the same commit that makes the
row run; `Cartridge::new` builds `Chip::Sgb` for it; every chip not yet implemented keeps today's line
`refused: <name>, not in v1 ($FFD6 = $XX)` byte for byte (whether "not in v1" should change once v2 ships
chips is an owner question, §7). Firmware that is not in the cartridge image is never in the repo and
never in a test (§3.8). Dependencies: #01 builds this; this issue depends only on #01.

Two facts specific to this chip. (1) `Chip::read` takes `&mut self`, because a read of $7000 clears a
flag and a read of $7800 advances an index; `Bus::peek` — which DMA uses for its A-bus reads
(`Bus::dma_read` calls `peek`) — then has the same side effects, which is what the ICD2 needs
(`7800` is DMA's fixed source). The debugger (#14) must not use that path for a viewer; it needs a
side-effect-free `Chip::peek`, the decided sixth call (#01 §3.1a item 3), returning the same
bytes without effects. (2) The chip owns a second, complete machine. `tick` is where it advances, and
catch-up is exact because `read`/`write` call `catch_up(now)` before serving a port (#01 §3.1a item 1),
so no S-CPU access ever sees a stale ICD2 or Game Boy state.

### 3.2 Modules

```
src/cart/chip/sgb/mod.rs      Sgb: the chip — ICD2 + GbMachine + the cart slot; read/write/tick/save/load
src/cart/chip/sgb/icd2.rs     the register file, four character buffers, packet slot, controller ports
src/cart/chip/sgb/clock.rs    the integer ledger (§3.5)
src/cart/chip/sgb/gb/mod.rs   GbMachine: Cpu + gb Bus + step(); power-on, reset, boot-ROM handover
src/cart/chip/sgb/gb/cpu/     taken from gb-rust (§3.3)
src/cart/chip/sgb/gb/ppu/     taken, with the SGB parts removed
src/cart/chip/sgb/gb/apu/     taken, integer mixer
src/cart/chip/sgb/gb/bus.rs   taken (the Game Boy's own address map)
src/cart/chip/sgb/gb/cart/    taken (header + all mappers)
src/cart/chip/sgb/gb/{timer,joypad,serial,cgb,vdma}.rs   taken
src/cart/chip/sgb/gb/receiver.rs   the 130-pulse packet receiver (from gb-rust's sgb::Responder)
```

Everything in `gb/` lives in the chip's own namespace because snes-rust already has modules called `cpu`,
`ppu`, `apu` and `bus`.

### 3.3 Which files come from `gb-rust`, and the reuse map

`gb-rust` (tree 449154a) is read-only: nothing is edited there, ever; files are copied into
snes-rust, edited **here**, and each gets a row in `docs/reuse-map.md` in the same commit as the copy.
Both repos are the same owner's, MIT OR Apache-2.0. Line counts are `wc -l` on that tree.

| `gb-rust` file | lines | snes-rust path under `src/cart/chip/sgb/gb/` | what changes |
|---|---|---|---|
| `src/cpu/mod.rs`, `alu.rs`, `opcodes.rs` | 383 + 270 + 537 | `cpu/` | `use` paths only. `Cpu::step(&mut Bus) -> u32` (machine cycles) is the stepping interface. |
| `src/ppu/mod.rs`, `render.rs` | 817 + 287 | `ppu/` | remove `sgb: Sgb`, `sgb_trn`, `apply_sgb_packet`, `clear_sgb_transfers`, the SGB-colour branch in `render_line` and the matching lines of `save_state`/`load_state`; add the line-done event (§3.4). |
| `src/apu/mod.rs`, `channel.rs` | 532 + 482 | `apu/` | remove `sgb`, `sgb_phase`, `sgb_cur`, `sgb_next`, `SGB_VOLUME`, `sgb_frame`; replace the `f32`/`f64` mixer and the `out` ring with the integer tap of §3.7. |
| `src/timer.rs`, `src/joypad.rs` | 199 + 146 | `timer.rs`, `joypad.rs` | `Shoulders` (the GBA's L/R) dropped. |
| `src/bus.rs` | 644 | `bus.rs` | remove `cheats` and `sgb_rx`; the `$FF00` arms call the receiver unconditionally; `BOOT_ROM_SIZE` moves here. |
| `src/serial.rs` | 352 | `serial.rs` | link cable removed (`link` import, `LinkMessage`): a transfer with no partner shifts in $FF. |
| `src/cgb.rs`, `src/vdma.rs` | 564 + 218 | `cgb.rs`, `vdma.rs` | taken whole and run **inert** (`console_cgb = false` always); fewest edits to proven code. Deleting them is a later, separate cleanup. |
| `src/cart/` (mod, header, romonly, mbc1/2/3/5/6/7, huc3, mmm01, m161, unl) | 3 154 | `cart/` | `use` paths; an `empty()` constructor (§3.8); the RTC is not fed a wall clock (§3.8). `Box<dyn Mbc>` stays — it already has `clone_box`. |
| `src/sgb/packets.rs`, the `Packet` and `Responder` parts only | about 200 | `receiver.rs` | `players` is set from $6003 bits 5-4, not from a decoded `MLT_REQ`; `deliver`, `Command`, `icons` and the sound request types are dropped. |

About 8 600 lines taken. **Not taken**, and why: `src/machine.rs` (the pieces worth keeping — the
post-boot start, the boot-ROM handover — are re-written small in `gb/mod.rs`); `src/boot.rs` (its
built-in page is a clean-room DMG splash that sends no SGB packets, which the BIOS requires, §2.9);
everything else in `src/sgb/` (`border`, `palettes`, `attr`, `areas`, `transfer`, `sound`, `spc/`) — the
real BIOS does all of that on the real S-CPU and SPC700, so it would be a second, wrong implementation;
`cheats.rs`, `link.rs`, `rewind.rs`, `record.rs`, `gba/`, and every front-end file.

`docs/reuse-map.md` as it stands says the opposite: its Not-copied row lists gb-rust's `src/cpu`, `ppu`,
`apu`, `cart`, `bus`, `machine`, `boot`, `cgb`, `gba` and `sgb` as not taken, and its introduction says the
core under the front end is written here. The implementing commit amends
both to say that v2 #08 takes the rows above into `src/cart/chip/sgb/gb/` and still takes nothing for
the SNES machine's own core. `gb-rust`'s state primitives have names snes-rust's `StateWriter` and
`StateReader` already have, except `StateReader::bytes()` returning a `Vec`; the implementer adds it or
rewrites the one or two callers with `bytes_into`.

### 3.4 What the Game Boy core's interface must become

The Game Boy is no longer a program with a frame loop (`Machine::run_frame`), it is a device with five
doors:

1. **Stepped by the master clock.** `GbMachine::step() -> u32` runs one CPU instruction (`Cpu::step`)
   and returns machine cycles; the ledger of §3.5 decides when. `Bus::tick` of the GB (one machine cycle
   = four dots, PPU and APU and timer and serial and OAM DMA, exactly as `gb-rust`) is unchanged; the
   cartridge's own speed doubling is off (CGB inert).
2. **Its LCD delivered line by line.** `Ppu` gains one field, `line_done: Option<u8>` — set to `Some(LY)`
   by `render_line` (and, when the LCD is off, from the 456-dot line boundaries the PPU already counts in
   `lcd_off_dots`, delivering shade-0 lines), taken by
   `GbMachine::step` after every instruction. An instruction is at most six machine cycles = 24 dots and
   a line is 456 dots, so at most one line completes per step. `step` hands each line's 160 shades
   (`ppu.frame[ly * 160 ..][..160]`) and `LY` to `Icd2::push_line`, which packs them into the write
   buffer (§3.6). No other PPU output is read.
3. **Its joypad fed from the ICD2.** `Icd2::controller_byte(player)` gives the byte the S-CPU last wrote
   to $6004+n; `GbMachine` calls `Joypad::set(Buttons(!byte))` whenever the current player's byte
   changes, exactly as `Machine::set_buttons` does in `gb-rust`. The player sequencing and the ID nibble
   is `receiver.rs`'s `read_joyp`, which `Bus::read_io` for `$FF00` calls when more than one player is on.
4. **Its packets to the ICD2.** `Bus::write_io` for `$FF00` calls `Receiver::write_joyp(value)`; a
   completed packet goes to `Icd2::push_packet`, which sets the flag of $6002 (§3.6).
5. **Its audio.** §3.7.

And two doors in:

6. **Reset.** `Icd2` write to $6003 with bit 7 = 0 holds the Game Boy: the ledger stops, `GbMachine` is
   re-built to its power-on state (cartridge RAM and board state kept; everything else from zero, which is
   a determinism choice — real RAM powers up random), the receiver and packet slot are cleared. Bit 7
   going to 1 starts it at the power-on state. UNVERIFIED: that a hardware reset also clears the ICD2's
   packet flag and buffers; test: the trace of §2.2 around the BIOS's own resets (the lock-up loop of
   §2.9 exercises exactly this).
7. **Cartridge and boot ROM insertion** (§3.8).

### 3.5 Stepping deterministically: the integer ledger

The ratio is an integer divisor `d` in {4, 5, 7, 9} (§2.7). The state is one signed 64-bit number.

```
tick(master_ticks):
    if held_in_reset: return
    ledger += master_ticks
    while ledger > 0:
        m = gb.step()                     // machine cycles this instruction took
        ledger -= m * 4 * d               // 4 dots per machine cycle, d master ticks per dot
```

It is the SPC700's own scheme (one instruction at a time, a signed ledger that may be overdrawn by up to
one instruction, repaid by the next slice), so determinism needs no new idea. The overdraft is at most
the longest instruction (CALL, six machine cycles, 6 × 4 × 9 = 216 master ticks at
the slowest divisor); because `Bus::tick` is called on every S-CPU access, the Game Boy is never more than
that behind or ahead of any S-CPU read of a port. A write to $6003 changes `d` from the next instruction
on and leaves the ledger alone. Over N frames the Game Boy gets exactly `N × 357 368 / (4d)` dots (minus
the overdraft), with no drift; the test of §6 item 8 pins this. The Game Boy's own audio rate and the
SPC700's are both exact functions of the master clock, so no float appears anywhere (§3.7).

### 3.6 The ICD2 model

State: `write_row` (0..17, = `min(LY / 8, 17)`), `write_buf` (0..3), `read_buf` (0..3), `read_index`
(0..511), four buffers of 512 bytes each (320 meaningful + 192 of $FF, which makes "indices 320..511 return
FFh bytes" a property of the storage rather than a branch), a packet slot (16 bytes) with `available:
bool`, four controller bytes (reset value $FF, i.e. "Released": UNVERIFIED that the hardware holds that
before the BIOS writes; the BIOS writes all it needs before reading), `players` (1, 2 or 4), `speed`
(0..3), `held` (bool). All integers; no floats.

Reads (after the §2.2 decode, in banks $00-$3F/$80-$BF only):

- $6000: `(write_row << 3) | write_buf`, bit 2 clear. $6002: `available as u8`, bits 7-1 clear. $600F: $21.
  The fullsnes table for chips with [600Fh]=21h is the model for unused reads: $6001 and $6004-$6005 read
  as $6000, $6003 and $6006-$6007 as $6002, $6008-$600E as $600F, $7801-$780F as $7800 (and, as a
  mirror, share its index increment — UNVERIFIED, test: only $7800 is ever DMA'd). $6800-$6FFF and
  any other unused address read open bus (`None`). The version $21 is chosen because its garbage is
  fully specified by fullsnes while the $61 behaviour is "usually" (§2.3).
- $7000-$700F: `packet[addr & 15]`; a read of $7000 clears `available`.
- $7800: `buffers[read_buf][read_index]`, then `read_index = (read_index + 1) & 511` ("after 512
  bytes, it wraps to index 0 within the same buffer row").

Writes: $6001 sets `read_buf = value & 3` and `read_index = 0`; $6003 sets `held = value & 0x80 == 0`,
`players` from bits 5-4 (0 → 1, 1 → 2, 3 → 4; 2 is not defined by fullsnes and is treated as 1), `speed
= value & 3`; $6004-$6007 store the byte; every other write is ignored. Bits fullsnes calls unknown are
stored nowhere and read nowhere.

`push_line(ly, shades[160])`: the shades are accumulated into the current write buffer in tile format:
tile `x/8`, byte `2 × (ly % 8)` for the low plane and `+1` for the high plane, bit `7 - x%8` — Pan Docs's
tile format of §2.4. When `ly % 8 == 7` the row is complete: `write_buf = (write_buf + 1) & 3`, and
`write_row` follows `LY`. (The choices flagged UNVERIFIED in §2.4 are in this function and nowhere else.)

`push_packet(p)`: copies 16 bytes into the slot and sets `available`.

### 3.7 Audio: the Game Boy into the S-DSP's output

The `gb-rust` APU mixes in `f32` and resamples with an `f64` accumulator; DESIGN §3.9 forbids both.
Changes in `gb/apu/`: the channel logic (all integer) is kept; the mixer becomes integer, in doubled
units so no `.5` appears: per channel the doubled offset is `2 × level − centre2`, where `centre2` is 15
for pulse and noise and `15 >> (volume_code − 1)` for the wave channel (what gb-rust's `center()` halves),
the four offsets are summed per side where $FF25 routes them, multiplied by `(NR50 side volume + 1)`, and
scaled by 68 into an `i16` (the largest sum is 4 × 15 × 8 = 480, and 480 × 68 = 32 640 fits).

`Sgb::tick` keeps one integer phase `a += master_ticks × 32 000`; each time `a ≥ 21 477 272` it subtracts
that and samples the APU's mix once, storing the pair in `latest: [i16; 2]` (zero-order hold; the same
nearest-sample method `gb-rust` uses; no resampling filter). The S-DSP's sample clock is the same ratio
(`SPC_CLOCK_HZ` / 32 = 32 000 per second of master time), so the two counts stay equal. `Bus` gains one
line after the chip's `tick`: `apu.ext_in = cart.chip.audio()` (`[0, 0]` for every other chip). `Apu`'s
`push_sample` adds `ext_in` to the DSP's `(l, r)` with saturation, **unless the DSP's FLG mute bit is set**
(§2.8). With `Chip::None`, `ext_in` is `[0, 0]` and every v1 sample is unchanged.

### 3.8 The Game Boy cartridge, the boot ROM, the files

Two inputs the S-CPU image does not contain. Both are the user's, both set through the front end's
settings, neither is ever in the repo or a test (shared rule 7).

**The Game Boy cartridge.** A second file, chosen by the user: a Game Boy ROM (`.gb`, `.gbc`, zipped like
SNES ROMs). Proposed UX, an OWNER decision (§7 Q1): a Game-section row *Game Boy cartridge…* (greyed out
unless the loaded SNES cartridge is a Super Game Boy), a `--gb <path>` flag (the headless/sweep
route), and the choice remembered in the config beside the recents. Changing it power-cycles the whole
machine, as swapping the cartridge on hardware does. With no cartridge chosen the slot is **empty**: the
GB `Cartridge::empty()` (a 32 KiB ROM-only image of $FF built at run time — no bytes in the repo) reads $FF
and ignores writes, per §2.10.

**The boot ROM.** Pan Docs and fullsnes say what it does (§2.9) but the 256 bytes are Nintendo's and
cannot be in the repo. Options, an OWNER decision (§7 Q2):

- **A (recommended): the owner supplies their own SGB boot ROM file** (256 bytes) through a settings row
  and `--sgb-boot <path>`. The GB core is then started the way `gb-rust`'s `with_boot_rom_sgb` starts it
  (PC = $0000, boot ROM mapped until $FF50 is written), and the six header packets come out of the boot
  ROM itself — nothing is guessed. A file that is not 256 bytes is refused by name.
  The owner's two files are pinned (`jobs/V2/FIRMWARE.md`): SGB1 `sgb_boot.bin`, 256 bytes,
  `SHA-256 0e4ddff3…`; SGB2 `sgb2_boot.bin`, 256 bytes, `SHA-256 fd243c4f…`; they differ in one byte, at
  offset 254 (`01` vs `FF`). **Two byte-different SGB1 boot dumps circulate under the same name**, so the
  hash decides and not the filename: a 256-byte file that matches neither digest is refused with both
  digests in the message.
  The S-CPU side needs no file at all: the library row's own image `Super Game Boy` is
  byte-for-byte the SGB1 system ROM (`SHA-1 973e1084…`, 262 144 bytes), identical to the
  `program.rom` image that SGB1 dump sets carry — so what §2.9's capture has to settle is the GB-side packet
  layout, not where the S-CPU program lives. SGB2's system ROM (`SHA-1 e5b2922c…`, 524 288 bytes) is also
  on disk, and no row in the library is it.
- **B: no boot ROM, synthesised handover.** Start at `Cpu::post_boot_sgb` (§2.9) and have the ICD2 inject
  six packets built from the GB cartridge header. Not specifiable today: the packet layout is UNVERIFIED
  (§2.9) and a wrong layout makes the BIOS lock up. It becomes specifiable after the one-off capture of
  §2.9 with option A.
- With no boot ROM file and no GB cartridge (the library row's own state) the design does **not**
  refuse: the Game Boy stays held in reset (nothing to run) and the BIOS runs alone. UNVERIFIED that this
  looks like the hardware's (it differs: §2.10's hardware sequence runs the boot ROM). If the owner would
  rather refuse, the line is `refused: SGB, boot ROM file not set` (proposed text, shared rule 7); the
  row would then be `refused` in an unconfigured sweep.

**Saves and the clock.** The Super Game Boy image has no RAM (§2.1, UNVERIFIED), so battery RAM and board
state belong to the Game Boy cartridge: `gb::Cartridge::{ram, board_save}`. They go to a file keyed by
the **GB cartridge's** name and CRC, not the BIOS's (§7 Q4: the `System` trait has one `battery_body`,
`cart_identity` and file stem today). The RTC (MBC3, HuC3) is **not** fed `now_ms` from a wall clock
(DESIGN §3.9: none inside `Machine`); the chip calls the RTC's `advance` with `elapsed_ms` computed from
its own master-tick count (an integer: `ticks × 1000 / 21 477 272`, carrying the remainder), so a cartridge
clock runs on emulated time, and is part of the state. The front end's `tick_rtc` is never called.

### 3.9 The loader

`Chipset::is_supported()` gains `Chipset::Sgb`; `Cartridge::new` builds `Chip::Sgb` with the empty slot; a
cartridge whose `$FFD6` is another unimplemented chip still prints today's line unchanged, one refusal per
unimplemented chip (§3.1). `Chipset::from_byte` is unchanged (E3 → Sgb). Detection is by header byte only.
The Super Game Boy 2 board has `$FFD6` = $00 plus a game code (fullsnes "SNES Cartridge ROM Header":
"Super Gameboy 2"), so it is not detected and not special-cased (§7 Q3). A GB cartridge the `gb` header
parser refuses (too small, bad header) is refused as `refused: Game Boy cartridge: <its message>`
(proposed text, §7 Q1) before the machine is built.

### 3.10 State

`Sgb::save_state` writes, after the chip tag byte: `d` index, `held`, the ledger (`i64`), the audio phase
and `latest`, the RTC millisecond carry; the ICD2 (`write_row`, `write_buf`, `read_buf`, `read_index`,
four 512-byte buffers, packet slot, `available`, four controller bytes, `players`, `speed`); the receiver
**including a packet in flight** (`receiving`, `received`, `packet`, `select`, `player`) — unlike
`gb-rust`, which drops a packet in flight on load, a SNES frame can end in the middle of the 2 600 M-cycle
transfer; the whole Game Boy: CPU registers, GB bus (WRAM 32 KiB, HRAM, IE/IF, boot-mapped flag, cycles),
PPU (VRAM both banks, OAM, registers, dot, mode, window state, `frame`, `line_done`), APU, timer, joypad,
serial, OAM DMA, `cgb` and `vdma` (inert but encoded), the boot-ROM-present flag; and the Game Boy
cartridge: ROM length, **CRC-32**, header checksum, mapper id and state, RAM bytes, RTC. On load a state
whose Game Boy cartridge CRC/length differs from the inserted one, or whose slot is empty where the
machine's is not (or the reverse), or whose boot-ROM-present flag differs, is `StateError::BadValue` —
the same rule the SNES cartridge already follows. No `f32`/`f64` in the encoding (the `f64` primitive is
unused). `STATE_VERSION` bumps by one.

## 4. What we do not build

- SGB2 (a different oscillator, `$FFD6` = $00 and a game code; no library row).
- Any high-level SGB emulation (what `src/sgb` does): packet decoding, palettes, attributes, the
  border, `JUMP`, the sound chip. The BIOS does them.
- The link cable (serial transfer with a partner) and multi-Game-Boy.
- Game Boy Color features: the CGB code is carried inert; a CGB-only cartridge will not run, which is
  also what the hardware does (the Super Game Boy has a monochrome CPU: fullsnes "SNES Cart Super
  Gameboy" says only "a fully featured gameboy").
- Cheats on the Game Boy side, rewind of the Game Boy alone, the debugger's Game Boy views (#14 may
  later).
- A phase lock to the SNES hblank (§2.7), any wall-clock input, any float.
- Players 2-4 until #10.

## 5. Acceptance

1. `Chipset::Sgb.is_supported()` is true; `Cartridge::new` of an image with `$FFD6` = $E3 builds
   `Chip::Sgb`; the refusal lines of all other unimplemented chips are byte-identical to today (test
   `refusal_lines_unchanged_for_other_chips`).
2. **Library row.** Super Game Boy — $FFD6 = $E3 — is `ok` at 600 frames in the sweep with
   the slot empty and without a boot ROM (or with the owner's, if Q2 chooses so for the sweep). Its
   checksum and colour count are measured by the implementer and **reported to the owner before anyone
   writes them into `docs/COMPAT-snes.md`** (the coordinator owns that file). If the measurement is
   `blank` or `phase`, the implementer reports it and the owner decides; it is not worked around in code.
3. Every ICD2 port of §2.3 has a unit test (§6 items 1-4), including each fullsnes mirror rule for version
   $21, the flag clear on $7000 only, $7800's FFh tail and 512 wrap, and $6003's three fields.
4. The packet path works end to end (§6 item 5): a Game Boy program built in code sends a packet through
   `$FF00`, and an S-CPU program built in code sees $6002 bit 0 set and reads the same 16 bytes.
5. The picture path works end to end (§6 item 6): a Game Boy program draws a known tile pattern with
   `BGP = $E4` and the S-CPU program DMAs the 320 bytes of a row from $7800 into WRAM; the bytes equal the
   tile bytes the Game Boy program wrote.
6. The clock is exact (§6 item 8): at each of the four speeds a Game Boy frame is 280 896 / 351 120 /
   491 568 / 632 016 master ticks, and N SNES frames give the dots §3.5 states.
7. Controllers (§6 item 7) and Game Boy audio (§6 item 9, including the mute) work as §2.6 and §2.8 say.
8. No `f32`/`f64` anywhere under `src/cart/chip/sgb/` (a source-scan test), and no wall-clock call.
9. State: a save at frame 300 reloaded in a fresh `Machine` gives the same checksums for frames 301-360
   as the uninterrupted run, and encode → decode → encode is byte-identical — for the row's own state
   (BIOS, empty slot) and for the integration program's state taken **in the middle of a packet**; a state
   from a different Game Boy cartridge is `BadValue`.
10. Every file under `src/cart/chip/sgb/gb/` that came from `gb-rust` has a row in `docs/reuse-map.md`
    (test: `reuse_map_lists_every_taken_gb_file`), the "Not copied" row is amended (§3.3), and `gb-rust`'s
    working tree is untouched (reviewer: `git status` in gb-rust is clean).
11. Gate: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test --release`, all
    green.
12. Sweep re-run (`scripts/sweep.sh <rom-dir>`): this row `ok` at 600 frames with its checksum and colour
    count measured and reported to the owner; **no row that is `ok` today changes checksum** (the 614 ok
    rows are the regression guard; `Chip::None` is byte-identical).

## 6. Tests to write

No cartridge or firmware byte is in any test. The S-CPU programs and the Game Boy cartridges are built
in code by the test (small assemblers or byte arrays of the test's own instructions); the SNES image
has `$FFD6` = $E3 and a LoROM header built in code; the Game Boy cartridge is ROM-only, 32 KiB, with a
header the `gb` parser accepts. The boot ROM, where a test needs one, is a few instructions the test
assembles itself.

1. `icd2_decode_a0_a3_a11_a15` — $6010 reads as $6000; $6800-$680F is open bus; $7000-$7FFF groups.
2. `icd2_unused_reads_mirror_for_chip_21h` — each fullsnes mirror row; `$600F` = $21.
3. `icd2_6002_flag_cleared_only_by_7000` — read $7001-$700F and $6002 first: flag stays; read $7000: clear.
4. `icd2_6003_fields` — bit 7 holds and releases the Game Boy; bits 5-4 → 1/2/4 players; bits 1-0 → divisor.
5. `packet_roundtrip_through_ff00` — 130 writes to `$FF00` per Pan Docs; S-CPU reads 16 identical bytes;
   also two packets back to back (pins the overwrite choice) and a state save mid-packet that resumes.
6. `character_row_dma_matches_game_boy_tiles` — the Game Boy draws 20 distinct tiles, `BGP = $E4`; the
   S-CPU polls $6000 for the row change, selects the old buffer via $6001, DMAs 320 bytes from $7800
   with a fixed source, compares with the written tile bytes; a 330-byte read returns $FF tail; a second
   read wraps at 512.
7. `controllers_active_low_and_ids` — S-CPU writes $6004 = $FE; Game Boy reads Right pressed through
   `$FF00` (action/direction selects); with `players` = 2 and P15 edges, the low nibble ID steps.
8. `gb_clock_exact_at_each_speed` — count GB dots over N SNES frames at divisors 4, 5, 7, 9; assert the
   ledger numbers of §3.5; plus `ledger_never_overdrawn_more_than_one_instruction`.
9. `gb_audio_reaches_output_and_obeys_mute` — GB program writes NR registers for a tone; the SNES output
   with the DSP silent is non-zero; with FLG bit 6 set it is zero; with `Chip::None` it is byte-identical
   to v1.
10. `empty_slot_reads_ff` and `reset_hold_stops_the_gb` — slot empty reads $FF; bit 7 = 0 stops the
    ledger and the PPU, bit 7 = 1 restarts at power-on.
11. `state_round_trip_byte_identical`, `state_refuses_other_gb_cart`, `state_refuses_boot_rom_mismatch`.
12. `no_floats_in_sgb_chip_sources`, `refusal_lines_unchanged_for_other_chips`,
    `reuse_map_lists_every_taken_gb_file`.
13. Local, `#[ignore]`d, owner-run: `capture_boot_rom_packets` (§2.9) and the library row with the owner's
    files; they print measurements, never bytes of firmware.

## 7. Risks and open questions for the owner

**Plumbing decisions already taken (coordinator; #01 builds them).** The shared chip interface gained six
refinements after this spec was drafted; where a question below overlaps one, this is the answer. (1) `read` and
`write` receive `now`, the access's master time, and the chip catches up to it before serving its port, so the S-CPU
never sees a stale port. (2) `read` receives the bus's open-bus value and may answer `Some(open_bus)` for an address its
board decodes to nothing; `None` still means "use the v1 decode". (3) A sixth, side-effect-free call `peek(addr)` serves
the debugger (#14), the diagnosis rings and tests; S-CPU reads **and DMA reads** keep the side-effecting `read`.
(4) The memory view is `CartMem { rom, ram, ram_dirty }`, so a chip that writes battery-backed RAM marks it dirty and the
`.srm` flush keeps working. (5) `Cartridge::with_firmware(rom, Option<&[u8]>)` brings an owner-supplied firmware file to
the loader; `Cartridge::new(rom)` means "no firmware". (6) The cartridge /IRQ reaches the S-CPU without the H/V-timer
gate — fullsnes "SNES Pinouts CPU Chip": "46    In  /IRQ (wired to Cartridge and Expansion Port)" — so `Bus::irq_pending`
becomes `(nmitimen & 0x30 != 0 && (irq_flag || ppu.irq)) || cart.irq()`, inert while no chip asserts it.

Risks: (1) the BIOS image is the only real client of the ICD2 and several timing details are UNVERIFIED
(§2.4 the row-advance dot and buffer numbering; §2.5 packet overwrite; §3.4 what a reset clears). The
mitigation is the access trace (§2.2): run the BIOS image headless with the ICD2 stubbed, as the sibling's
JOB-128 did, before writing the model. (2) A Game Boy core run from the master clock exposes timing the
handheld never had: the picture is produced at 61.17 Hz. (3) The size: ~8 600 lines of host code plus a
register model, plus the integer audio rewrite; it could be split into two issues (the ICD2 and a Game Boy
that runs, then audio and boot-ROM) if the owner prefers.

Questions:

1. **Q1 — Game Boy cartridge pick UX.** A *Game Boy cartridge…* row plus `--gb <path>`, remembered in
   config (proposed)? Or a prompt at load? Also the refusal text for a bad Game Boy file.
2. **Q2 — Boot ROM.** Option A (owner supplies the 256-byte SGB boot ROM; recommended), option B
   (synthesised handover, needs the capture of §2.9 first), or refuse without it? What the sweep uses.
3. **Q3 — SGB2** (`$FFD6` = $00, game code "042J"): out of scope here, and no per-title detection.
4. **Q4 — Saves and states.** Battery RAM and state files named from the Game Boy cartridge instead of the
   BIOS image: needs the `System` trait's `battery_body`/`cart_identity` (and the front end's file stem) to
   say which cartridge. Allowed to grow that surface?
5. **Q5 — RTC** of MBC3/HuC3 cartridges runs on emulated time (§3.8), not the wall clock: OK?
6. **Q6 — Level** of Game Boy audio against the S-DSP (§2.8): equal full scale until measured; one constant.
7. **Q7 — Refusal wording** "not in v1" once v2 ships chips (the shared question).
8. **Q8 — Inert CGB code** carried (§3.3), or deleted at copy time?
9. **Q9 — `Box<dyn Mbc>`** inside the chip: the shared plumbing says *enum, not a trait object* for chip
   dispatch; the Game Boy's mapper list is a trait object that already clones. Accepted as internal?
10. **Q10 — Library row 'ok' with an empty slot**: the hardware's empty-slot behaviour (§2.10) is not what
    the design does without a boot ROM (§3.8). Acceptable for the sweep?
11. **Q11 — Debugger (#14)** needs the side-effect-free `Chip::peek` of §3.1; **answered by #01 §3.1a item 3** — it is the sixth call and #01 builds it, so this issue only implements it.

Size: XL — an ICD2 register model plus a hosted second machine (about 8 600 lines taken from `gb-rust`, edited, with the audio mixer rewritten in integers and the packet receiver, state and cartridge-pick plumbing built around it), several behaviours UNVERIFIED until the BIOS is traced, and an owner decision on firmware.
Depends on: #01
