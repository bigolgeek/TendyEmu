//! The CX4: Capcom's Hitachi HG51B169 soldered between the S-CPU and the cartridge ROM, emulated
//! at the program level — the cartridge's own 16-bit program does the work.
//!
//! Public record (spec `docs/specs/snes/05-cx4.md`): fullsnes "SNES Cart Capcom CX4 (programmable
//! RISC CPU) (Mega Man X 2-3) (2 games)" for the memory map, the board and the function table;
//! fullsnes "SNES Cart Capcom CX4 - I/O Ports" for the register map; fullsnes "SNES Cart Capcom
//! CX4 - Opcodes" for the 64-slot table; fullsnes "CX4 CPU Misc" for little-endian order and the
//! carry polarity; fullsnes "CX4 Timings (Unknown)" for everything fullsnes says it does not know.
//!
//! Every gap fullsnes leaves is an `UNVERIFIED:` pick with a [`Ledger`] counter beside it, so the
//! open questions are measurements rather than silence. The ledger never influences execution and
//! is not part of the save state.
//!
//! Nothing here identifies a title: the program is whatever the image holds, the data ROM is the
//! file the user supplied, and the only constants are the crystal ratio of §3.5 and the chip's own
//! memory sizes.

use super::CartMem;
use super::cx4_data::{self, DATA_ROM_ENTRIES};
use crate::addr::Addr;
use crate::cart::{Board, map};
use crate::state::{StateError, StateReader, StateWriter};

/// The cartridge's own 20.000 MHz crystal (fullsnes "External Oscillators (in Cartridges)":
/// "CX4 20.000MHz"), as master ticks per chip cycle: 20 000 000 / 8 over 21 477 272 / 8.
pub const NUM: u64 = 2_500_000;
/// The master clock's half of the same ratio, 21 477 272 / 8.
pub const DEN: u64 = 2_684_659;
/// Chip cycles per instruction. fullsnes gives `??` for every `Clks` cell; 1 is the model's pick
/// (`UNVERIFIED:` L1).
pub const CYCLES_PER_OP: u64 = 1;

/// 1 024 little-endian 24-bit data-ROM entries (fullsnes: "CX4ROM (3Kbytes) (1024 values of
/// 24bit each)"); the file itself is parsed in [`cx4_data`].
pub use cx4_data::DATA_ROM_BYTES;
/// The chip's own data RAM, 3 KiB at `$6000` (fullsnes "Memory layout": "Data RAM is 4x384x16-bit").
const RAM_BYTES: usize = 3 * 1024;
/// fullsnes gives 8 and 16 for the call stack's depth; 16 frames are kept so both models of L4 can
/// be measured (spec §3.4).
const STACK_FRAMES: usize = 16;
const MASK24: u32 = 0x00FF_FFFF;
/// The ports the S-CPU reads and writes, `$7F40`-`$7F52`.
const PORT_BYTES: usize = 0x13;
/// `$7F6A`-`$7F6F`: the NMI and IRQ vectors the S-CPU can write (the other vector bytes are ROM).
const VECTOR_BYTES: usize = 6;

/// The `<op>` constants of fullsnes "SNES Cart Capcom CX4 - Opcodes": "50h Constant 000000h" ..
/// "5Fh Constant 00FEFFh", in order.
const CONSTANTS: [u32; 16] = [
    0x0000_0000,
    0x00FF_FFFF,
    0x0000_FF00,
    0x00FF_0000,
    0x0000_FFFF,
    0x00FF_FF00,
    0x0080_0000,
    0x007F_FFFF,
    0x0000_8000,
    0x0000_7FFF,
    0x00FF_7FFF,
    0x00FF_FF7F,
    0x0001_0000,
    0x00FE_FFFF,
    0x0000_0100,
    0x0000_FEFF,
];

/// One call-stack entry: the page travels with the word, because fullsnes does not say whether a
/// stacked entry carries it (`UNVERIFIED:` L4) and both models must be measurable.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Frame {
    page: u16,
    pc: u8,
}

/// The counters that turn spec §2.10's gap list into measurements. Diagnostic only: never saved,
/// never read by execution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    /// Instructions executed.
    pub instructions: u64,
    /// Commands started through `$7F4F`.
    pub commands: u64,
    /// The master time of the first command, as a frame number (`None` before one).
    pub first_command_frame: Option<u64>,
    /// The deepest the call stack has been.
    pub max_depth: u8,
    /// The longest command, in instructions.
    pub max_steps_per_command: u32,
    /// L3: an undefined opcode slot, an undefined `<op>` code or an unknown byte selector ran.
    pub l3_undefined: u64,
    /// L5: a jump or call with the `p` bit set ran (the page comes from `$7F4D-E`).
    pub l5_paged_branch: u64,
    /// L5: sequential execution ran off the end of a 256-word page.
    pub l5_page_wrap: u64,
    /// L6: a write reached `$7F48`, `$7F4C`, `$7F50-$7F52`.
    pub l6_unknown_port_writes: u64,
    /// L6: `$7F4F` was written while a command was running (stored, not restarted).
    pub l6_start_while_busy: u64,
    /// L7: DMA set the busy bit through `$7F47`.
    pub l7_dma_started: u64,
    /// L8: the S-CPU read `$8000-$FFFF` while the chip held the ROM.
    pub l8_open_bus_rom_reads: u64,
    /// L9: a DMA direction other than `$00`.
    pub l9_dma_bad_direction: u64,
    /// L9: a DMA byte that fell outside the 3 KiB destination.
    pub l9_dma_dropped_bytes: u64,
    /// L10: a chip read of an address the LoROM image does not cover.
    pub l10_out_of_rom: u64,
    /// L12: `MH` or `ML` read in the instruction right after a multiply.
    pub l12_mul_then_read: u64,
    /// L2: a branch taken while the last flag writer was an instruction fullsnes marks `?`.
    pub flag_branches_after_unknown: u64,
}

/// The CX4 chip.
#[derive(Clone)]
pub struct Cx4 {
    // The 24-bit working registers of §3.4.
    a: u32,
    mh: u32,
    ml: u32,
    ext_dta: u32,
    ext_ptr: u32,
    rom_dta: u32,
    ram_dta: u32,
    ram_ptr: u32,
    /// R0..R15, the same bytes the S-CPU sees at `$7F80+N*3`.
    r: [u32; 16],
    n: bool,
    z: bool,
    c: bool,
    /// The executing program page, `PC/200h`. Only a start at `$7F4F` moves it.
    prg_page: u16,
    /// The word index inside the page.
    pc: u8,
    stack: [Frame; STACK_FRAMES],
    depth: u8,
    busy: bool,
    /// `$612E` captured a ROM byte; `finish ext_dta` ends the read.
    ext_pending: bool,
    ext_byte: u8,
    /// Chip cycles a running DMA still owes; while non-zero the core does not step.
    dma_debt: u32,
    /// The raw bytes of `$7F40-$7F52`, which is what a read of them answers back.
    port: [u8; PORT_BYTES],
    /// The raw bytes of `$7F6A-$7F6F`.
    vector: [u8; VECTOR_BYTES],
    ram: [u8; RAM_BYTES],
    /// The instruction budget, in units of `1/DEN` of a chip cycle.
    acc: u64,
    /// Master ticks the chip has been advanced to.
    now_seen: u64,
    /// The parsed data ROM: 1 024 24-bit entries. A pure function of the file, so not state.
    data_rom: [u32; DATA_ROM_ENTRIES],
    /// CRC32 of the firmware file; the save state records it so the wrong dump is refused.
    firmware_crc32: u32,
    ledger: Ledger,
    /// Whether the last instruction to touch a flag was one fullsnes marks `NZC` (L2).
    last_flag_documented: bool,
    /// Whether the last instruction was a multiply, for the L12 read-after-multiply counter.
    after_mul: bool,
    steps_this_command: u32,
    /// An operand addressed past the 3 KiB (`UNVERIFIED:` L3).
    bad_ram_index: u64,
}

impl Cx4 {
    /// The chip with the data ROM the user supplied, or `None` when the file is not 3 072 bytes.
    ///
    /// fullsnes "CX4ROM (3Kbytes) (1024 values of 24bit each)"; the entries are little-endian
    /// (fullsnes "CX4 CPU Misc": "All values are little-endian (opcodes, I/O Ports, cx4rom-ROM-Image,
    /// etc)"). Nothing is generated from the formulas: the dump is the table (spec §2.5).
    pub fn new(data_rom: &[u8]) -> Option<Cx4> {
        let entries = cx4_data::parse(data_rom)?;
        Some(Cx4::power_on(entries, crate::checksum::crc32(data_rom)))
    }

    /// Whether the chip drives an address on the S-CPU's A-bus.
    ///
    /// The ROM window is the board's while the chip is idle, and `drives` cannot see the busy bit,
    /// so only the parts that are always the chip's are claimed here (spec §3.3).
    pub fn drives(addr: Addr) -> bool {
        let bank = addr.bank();
        let offset = addr.offset();
        if matches!(bank, 0x00..=0x3F | 0x80..=0xBF) {
            return matches!(
                offset,
                0x6000..=0x6BFF | 0x7F40..=0x7F52 | 0x7F5E | 0x7F6A..=0x7F6B | 0x7F6E..=0x7F6F
                    | 0x7F80..=0x7FAF
            );
        }
        matches!(bank, 0x70..=0x77) && offset <= 0x7FFF
    }

    /// The diagnostic counters (spec §3.9).
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// R0..R15, as the S-CPU sees them at `$7F80+N*3`.
    pub fn register(&self, index: usize) -> u32 {
        self.r[index & 0x0F]
    }

    /// The chip's own 3 KiB data RAM.
    pub fn ram(&self) -> &[u8] {
        &self.ram
    }

    /// The parsed data ROM.
    pub fn data_rom(&self) -> &[u32; DATA_ROM_ENTRIES] {
        &self.data_rom
    }

    /// Bit 6 of `$7F5E`.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// `$7F4D-E`: the page register software (`mov prg_page`) and the S-CPU write, which a paged
    /// jump reads.
    fn page_register(&self) -> u16 {
        u16::from(self.port[0x0D]) | u16::from(self.port[0x0E]) << 8
    }

    /// `$7F49-B`: the 24-bit LoROM address the program is based at.
    fn program_base(&self) -> u32 {
        u32::from(self.port[0x09])
            | u32::from(self.port[0x0A]) << 8
            | u32::from(self.port[0x0B]) << 16
    }

    /// A byte of the cartridge ROM at a 24-bit address, through the same function the S-CPU's read
    /// path uses, so the two agree by construction (spec §3.4).
    fn rom_byte(&mut self, mem: &CartMem, address: u32) -> u8 {
        let mask = mem.rom.len().wrapping_sub(1);
        let raw = map::rom_offset(Board::LoRom, Addr(address & MASK24), usize::MAX);
        if raw > mask {
            self.ledger.l10_out_of_rom += 1;
            return 0;
        }
        let at = map::rom_offset(Board::LoRom, Addr(address & MASK24), mask);
        mem.rom.get(at).copied().unwrap_or(0)
    }

    /// The 16-bit little-endian instruction word at `((prg_page * 256 + pc) * 2) + base` (fullsnes's
    /// own address formula, quoted in spec §2.3).
    fn fetch(&mut self, mem: &CartMem) -> u16 {
        let word = u32::from(self.prg_page) * 256 + u32::from(self.pc);
        let address = self.program_base().wrapping_add(word.wrapping_mul(2)) & MASK24;
        let low = u32::from(self.rom_byte(mem, address));
        let high = u32::from(self.rom_byte(mem, address.wrapping_add(1) & MASK24));
        (low | high << 8) as u16
    }

    /// Runs the chip up to master time `target` (spec §3.5) and drains what is due.
    fn catch_up(&mut self, mem: &mut CartMem, target: u64) {
        if target > self.now_seen {
            self.acc += (target - self.now_seen) * NUM;
            self.now_seen = target;
        }
        self.run(mem);
    }

    /// Spends the budget: DMA debt first, then instructions, then the idle cap.
    fn run(&mut self, mem: &mut CartMem) {
        let budget = DEN * CYCLES_PER_OP;
        while self.dma_debt > 0 && self.acc >= budget {
            self.acc -= budget;
            self.dma_debt -= 1;
            if self.dma_debt == 0 {
                self.busy = false;
            }
        }
        while self.dma_debt == 0 && self.busy && self.acc >= budget {
            self.acc -= budget;
            self.step(mem);
            self.ledger.instructions += 1;
            self.steps_this_command = self.steps_this_command.saturating_add(1);
        }
        // Idle time is not banked, so a chip that sat still does not run a burst when started.
        if !self.busy {
            self.acc = self.acc.min(budget - 1);
        }
        self.ledger.max_steps_per_command = self
            .ledger
            .max_steps_per_command
            .max(self.steps_this_command);
    }

    /// One instruction.
    fn step(&mut self, mem: &mut CartMem) {
        let word = self.fetch(mem);
        let previous_depth = self.depth;
        self.pc = self.pc.wrapping_add(1);
        if self.pc == 0 {
            // fullsnes does not say whether the page advances here (`UNVERIFIED:` L5); the model
            // wraps inside the page and counts the event.
            self.ledger.l5_page_wrap += 1;
        }
        let was_after_mul = self.after_mul;
        self.after_mul = false;
        let ss = u32::from((word >> 8) & 3);
        let op = (word & 0xFF) as u8;
        let imm = u32::from(op);
        match word >> 10 {
            0x00 => {}
            // 0400h.
            0x01 => self.undefined(),
            0x02 => self.branch(mem, word, false, true),
            0x03 => self.branch(mem, word, false, self.z),
            0x04 => self.branch(mem, word, false, self.c),
            0x05 => self.branch(mem, word, false, self.n),
            // 1800h.
            0x06 => self.undefined(),
            // `finish ext_dta`: the byte `$612E` captured is already in `ext_dta`.
            0x07 => self.ext_pending = false,
            // 2000h.
            0x08 => self.undefined(),
            0x09 => self.skip_condition(word),
            0x0A => self.branch(mem, word, true, true),
            0x0B => self.branch(mem, word, true, self.z),
            0x0C => self.branch(mem, word, true, self.c),
            0x0D => self.branch(mem, word, true, self.n),
            // 3800h.
            0x0E => self.undefined(),
            0x0F => {
                // `ret`: the frame carries the page, which the model always stored (L4).
                if self.depth == 0 {
                    self.ledger.l3_undefined += 1;
                } else {
                    self.depth -= 1;
                    let frame = self.stack[usize::from(self.depth)];
                    self.prg_page = frame.page;
                    self.pc = frame.pc;
                }
            }
            // `inc ext_ptr`, 24-bit.
            0x10 => self.ext_ptr = self.ext_ptr.wrapping_add(1) & MASK24,
            // 4400h.
            0x11 => self.undefined(),
            0x12 => self.compare(mem, op, ss, false),
            0x13 => self.compare(mem, op, ss, true),
            0x14 => self.compare_with_a(mem, op, ss, false),
            0x15 => self.compare_with_a(mem, op, ss, true),
            // `mov A,A.?/lsb/lsw/?`: the operand is a part of A itself. fullsnes marks three of the
            // four selectors `?`, so the plain reading is a mask (UNVERIFIED: L3).
            0x16 => self.mov_self(ss),
            // 5C00h.
            0x17 => self.undefined(),
            0x18 => self.mov_to_operand(mem, (word >> 8) & 3, imm, false),
            0x19 => self.mov_to_operand(mem, (word >> 8) & 3, imm, true),
            0x1A => self.movb_load(mem, op, (word >> 8) & 3),
            0x1B => self.movb_load_indexed(imm as u8, (word >> 8) & 3),
            0x1C => self.mov_data_rom(mem, op),
            // 7400h.
            0x1D => self.undefined(),
            0x1E => self.mov_page((word >> 8) & 1 != 0, op, false),
            0x1F => self.mov_page((word >> 8) & 1 != 0, op, true),
            0x20 => self.add(mem, op, ss, false),
            0x21 => self.add(mem, op, ss, true),
            0x22 => self.sub_operand_first(mem, op, ss, false),
            0x23 => self.sub_operand_first(mem, op, ss, true),
            0x24 => self.sub_a_first(mem, op, ss, false),
            0x25 => self.sub_a_first(mem, op, ss, true),
            0x26 => self.multiply(mem, op, false),
            0x27 => self.multiply(mem, op, true),
            // A000h, A400h: not in fullsnes's table.
            0x28 | 0x29 => self.undefined(),
            0x2A => self.logic(mem, op, ss, Logic::Xor, false),
            0x2B => self.logic(mem, op, ss, Logic::Xor, true),
            0x2C => self.logic(mem, op, ss, Logic::And, false),
            0x2D => self.logic(mem, op, ss, Logic::And, true),
            0x2E => self.logic(mem, op, ss, Logic::Or, false),
            0x2F => self.logic(mem, op, ss, Logic::Or, true),
            0x30 => self.shift(mem, op, Shift::Shr, false),
            0x31 => self.shift(mem, op, Shift::Shr, true),
            0x32 => self.shift(mem, op, Shift::Sar, false),
            0x33 => self.shift(mem, op, Shift::Sar, true),
            0x34 => self.shift(mem, op, Shift::Ror, false),
            0x35 => self.shift(mem, op, Shift::Ror, true),
            0x36 => self.shift(mem, op, Shift::Shl, false),
            0x37 => self.shift(mem, op, Shift::Shl, true),
            0x38 => self.mov_from_a(mem, op),
            // E400h.
            0x39 => self.undefined(),
            0x3A => self.movb_store(mem, op, (word >> 8) & 3),
            0x3B => self.movb_store_indexed(imm as u8, (word >> 8) & 3),
            0x3C => self.exchange(mem, op),
            // F400h, F800h.
            0x3D | 0x3E => self.undefined(),
            0x3F => {
                // `stop`: fullsnes "FC00h ... stop, and clear Port [FF5E].bit6".
                self.busy = false;
                self.ledger.max_steps_per_command = self
                    .ledger
                    .max_steps_per_command
                    .max(self.steps_this_command);
            }
            _ => self.undefined(),
        }
        // L12: the next instruction read `MH`/`ML`; `?` on the table says the latency is unknown.
        if was_after_mul && matches!(op, 0x01 | 0x02) && !matches!(word >> 10, 0x26 | 0x27) {
            self.ledger.l12_mul_then_read += 1;
        }
        self.ledger.max_depth = self.ledger.max_depth.max(previous_depth.max(self.depth));
    }

    fn undefined(&mut self) {
        self.ledger.l3_undefined += 1;
    }

    /// The `<op>` operand's value, or `None` for a code fullsnes does not list.
    fn operand(&mut self, mem: &CartMem, op: u8) -> Option<u32> {
        Some(match op {
            0x00 => self.a,
            0x01 => self.mh,
            0x02 => self.ml,
            0x03 => self.ext_dta,
            0x08 => self.rom_dta,
            0x0C => self.ram_dta,
            0x13 => self.ext_ptr,
            0x1C => self.ram_ptr,
            // "2Eh Special snesrom[ext_ptr] (?) ;for use by opcode 612Eh only (?)".
            0x2E => u32::from(self.captured_byte(mem)),
            0x50..=0x5F => CONSTANTS[usize::from(op - 0x50)],
            0x60..=0x6F => self.r[usize::from(op - 0x60)],
            _ => return None,
        })
    }

    /// The second byte of an instruction: a literal in the `<imm>` slots, the named operand's
    /// value in the `<op>` ones. fullsnes's table alternates the two on every arithmetic row.
    fn value(&mut self, mem: &CartMem, op: u8, immediate: bool) -> Option<u32> {
        if immediate {
            Some(u32::from(op))
        } else {
            self.operand(mem, op)
        }
    }

    /// The same operand in write position, or `false` when it is read-only or undefined.
    fn store_operand(&mut self, op: u8, value: u32) -> bool {
        let value = value & MASK24;
        match op {
            0x00 => self.a = value,
            0x01 => self.mh = value,
            0x02 => self.ml = value,
            0x03 => self.ext_dta = value,
            0x08 => self.rom_dta = value,
            0x0C => self.ram_dta = value,
            0x13 => self.ext_ptr = value,
            0x1C => self.ram_ptr = value,
            0x60..=0x6F => self.r[usize::from(op - 0x60)] = value,
            _ => return false,
        }
        true
    }

    /// `$612E`: the byte at `ext_ptr`, captured now, with `ext_ptr` left alone (the caller's `inc`
    /// moves it). Capture-at-`$612E` is the reading consistent with fullsnes's own
    /// `movb ext_dta,[ext_ptr] / inc ext_ptr / finish ext_dta` sequence.
    fn captured_byte(&mut self, mem: &CartMem) -> u8 {
        let byte = self.rom_byte(mem, self.ext_ptr);
        self.ext_pending = true;
        self.ext_byte = byte;
        byte
    }

    /// A jump or call: `p` (bit 9) picks the page source (`UNVERIFIED:` L5).
    ///
    /// `p` clear keeps the executing page — the `addr` form. `p` set takes the page the software
    /// loaded into `$7F4D-E` with `mov prg_page` — the `prg_page:addr` form. The executing page is a
    /// separate field, so the `mov` does not move execution.
    fn branch(&mut self, mem: &mut CartMem, word: u16, call: bool, taken: bool) {
        if word >> 9 & 1 != 0 {
            self.ledger.l5_paged_branch += 1;
        }
        if !taken {
            return;
        }
        if !self.last_flag_documented {
            self.ledger.flag_branches_after_unknown += 1;
        }
        if call {
            if usize::from(self.depth) < STACK_FRAMES {
                self.stack[usize::from(self.depth)] = Frame {
                    page: self.prg_page,
                    pc: self.pc,
                };
                self.depth += 1;
            } else {
                // A deeper call than the model holds is a stuck program, not a modelled wrap.
                self.undefined();
            }
        }
        if word >> 9 & 1 != 0 {
            self.prg_page = self.page_register();
        }
        self.pc = (word & 0xFF) as u8;
        self.after_mul = false;
        let _ = mem;
    }

    /// `2400h+nn0000000n`: skip the next word when the selected flag matches.
    ///
    /// The pairs of fullsnes's syntax `<?/?/nc/c/nz/z/ns/s>` are `nn`, and bit 0 is fullsnes's own
    /// "00h Skip next opcode if selected flag is zero" / "01h ... if selected flag is set".
    fn skip_condition(&mut self, word: u16) {
        let flag = match (word >> 8) & 3 {
            1 => Some(self.c),
            2 => Some(self.z),
            3 => Some(self.n),
            // `nn = 0`: fullsnes has no condition for either polarity (`UNVERIFIED:` L3).
            _ => None,
        };
        let Some(flag) = flag else {
            self.undefined();
            return;
        };
        if flag == (word & 1 != 0) {
            self.pc = self.pc.wrapping_add(1);
            if self.pc == 0 {
                self.ledger.l5_page_wrap += 1;
            }
        }
    }

    /// `4800h`/`4C00h`: `cmp <op|imm>,A*scale`. fullsnes marks the flag cell `?`, so the natural
    /// reading — flags from `operand - scaled A` — is the table's line for these slots (L2).
    fn compare(&mut self, mem: &CartMem, op: u8, ss: u32, immediate: bool) {
        let Some(lhs) = self.value(mem, op, immediate) else {
            self.undefined();
            return;
        };
        let rhs = scale(self.a, ss);
        self.flags_sub(lhs, rhs);
        self.last_flag_documented = false;
    }

    /// `5000h`/`5400h`: `cmp A*scale,<op|imm>`. fullsnes marks these `NZC`, the documented ones.
    fn compare_with_a(&mut self, mem: &CartMem, op: u8, ss: u32, immediate: bool) {
        let Some(rhs) = self.value(mem, op, immediate) else {
            self.undefined();
            return;
        };
        let lhs = scale(self.a, ss);
        self.flags_sub(lhs, rhs);
        self.last_flag_documented = true;
    }

    /// `5800h+ss00000000`: `mov A,A.?/lsb/lsw/?`.
    fn mov_self(&mut self, ss: u32) {
        match ss {
            // `?`: no part named, so nothing moves.
            0 | 3 => {
                if ss == 3 {
                    self.undefined();
                }
            }
            1 => self.a &= 0xFF,
            _ => self.a &= 0xFFFF,
        }
    }

    /// `6000h`/`6400h`: `mov A/ext_dta/?/prg_page,<op|imm>`.
    fn mov_to_operand(&mut self, mem: &mut CartMem, selector: u16, imm: u32, immediate: bool) {
        let value = if immediate {
            imm
        } else {
            match self.operand(mem, imm as u8) {
                Some(value) => value,
                None => return self.undefined(),
            }
        };
        match selector {
            0 => self.a = value & MASK24,
            1 => self.ext_dta = value & MASK24,
            3 => self.set_page_register(value),
            // `?`: no destination named.
            _ => self.undefined(),
        }
    }

    /// `7800h`/`7C00h`: `mov prg_page.lsb/msb,<op|imm>`.
    fn mov_page(&mut self, high: bool, op: u8, immediate: bool) {
        let value = if immediate {
            u32::from(op)
        } else {
            match self.operand_or_zero(op) {
                Some(value) => value & 0xFF,
                None => return self.undefined(),
            }
        };
        self.set_page_lane(high, value as u8);
    }

    fn set_page_register(&mut self, value: u32) {
        self.port[0x0D] = value as u8;
        self.port[0x0E] = (value >> 8) as u8;
    }

    fn set_page_lane(&mut self, high: bool, value: u8) {
        self.port[if high { 0x0E } else { 0x0D }] = value;
    }

    /// `operand` for a read-only use that has no `CartMem`; the special `$2E` code reads 0.
    fn operand_or_zero(&mut self, op: u8) -> Option<u32> {
        Some(match op {
            0x00 => self.a,
            0x01 => self.mh,
            0x02 => self.ml,
            0x03 => self.ext_dta,
            0x08 => self.rom_dta,
            0x0C => self.ram_dta,
            0x13 => self.ext_ptr,
            0x1C => self.ram_ptr,
            0x2E => u32::from(self.ext_byte),
            0x50..=0x5F => CONSTANTS[usize::from(op - 0x50)],
            0x60..=0x6F => self.r[usize::from(op - 0x60)],
            _ => return None,
        })
    }

    /// `6800h`: `movb ram_dta.lsb/mid/msb/?,cx4ram[<op>]` — the operand's value is the index.
    fn movb_load(&mut self, mem: &CartMem, op: u8, lane: u16) {
        let Some(index) = self.operand(mem, op) else {
            return self.undefined();
        };
        let Some(byte) = self.ram_byte(index) else {
            return;
        };
        self.ram_dta_set(lane, byte);
    }

    /// `6C00h`: `movb ram_dta.lsb/mid/msb/?,cx4ram[ram_ptr+<imm>]`.
    fn movb_load_indexed(&mut self, imm: u8, lane: u16) {
        let address = self.ram_ptr.wrapping_add(u32::from(imm));
        let Some(byte) = self.ram_byte(address) else {
            return;
        };
        self.ram_dta_set(lane, byte);
    }

    /// `E800h`: `movb cx4ram[<op>],ram_dta.lsb/mid/msb/?` — the operand's value is the index.
    fn movb_store(&mut self, mem: &CartMem, op: u8, lane: u16) {
        let Some(index) = self.operand(mem, op) else {
            return self.undefined();
        };
        let Some(byte) = self.ram_dta_get(lane) else {
            return;
        };
        self.ram_write(index, byte);
    }

    /// `EC00h`: `movb cx4ram[ram_ptr+<imm>],ram_dta.lsb/mid/msb/?`.
    fn movb_store_indexed(&mut self, imm: u8, lane: u16) {
        let address = self.ram_ptr.wrapping_add(u32::from(imm));
        let Some(byte) = self.ram_dta_get(lane) else {
            return;
        };
        self.ram_write(address, byte);
    }

    fn ram_byte(&mut self, address: u32) -> Option<u8> {
        let at = address as usize;
        if at < RAM_BYTES {
            Some(self.ram[at])
        } else {
            // Past the 3 KiB the address names nothing (`UNVERIFIED:` L3): the access is dropped.
            self.bad_ram_index += 1;
            None
        }
    }

    fn ram_write(&mut self, address: u32, byte: u8) {
        let at = address as usize;
        if at < RAM_BYTES {
            self.ram[at] = byte;
        } else {
            self.bad_ram_index += 1;
        }
    }

    /// Writes one byte into the `ram_dta` lane the selector names; the others keep their bytes.
    fn ram_dta_set(&mut self, lane: u16, byte: u8) {
        let Some(shift) = lane_shift(lane) else {
            return self.undefined();
        };
        let mask = u32::from(0xFFu8) << shift;
        self.ram_dta = (self.ram_dta & !mask) | (u32::from(byte) << shift);
    }

    /// One lane of `ram_dta`, little-endian (the same order the ports and the data ROM use).
    fn ram_dta_get(&mut self, lane: u16) -> Option<u8> {
        let Some(shift) = lane_shift(lane) else {
            self.undefined();
            return None;
        };
        Some((self.ram_dta >> shift) as u8)
    }

    /// `7000h`: `mov rom_dta,cx4rom[<op>*3]` — the operand is the entry index.
    fn mov_data_rom(&mut self, mem: &CartMem, op: u8) {
        let Some(index) = self.operand(mem, op) else {
            return self.undefined();
        };
        if index > 0x03FF {
            // The mask width is not documented (`UNVERIFIED:` L3): mask to ten bits and count.
            self.ledger.l3_undefined += 1;
        }
        self.rom_dta = self.data_rom[(index & 0x03FF) as usize];
        self.after_mul = false;
    }

    /// `8000h`/`8400h`: `add A,A/A*2/A*100h/A*10000h,<op|imm>`.
    fn add(&mut self, mem: &CartMem, op: u8, ss: u32, immediate: bool) {
        let Some(rhs) = self.value(mem, op, immediate) else {
            return self.undefined();
        };
        let lhs = scale(self.a, ss);
        let sum = u64::from(lhs) + u64::from(rhs);
        self.a = (sum as u32) & MASK24;
        self.c = sum > u64::from(MASK24);
        self.flags_nz(self.a);
        self.last_flag_documented = false;
    }

    /// `8800h`/`8C00h`: `sub A,<op|imm>,A*scale` — the operand is the first source.
    fn sub_operand_first(&mut self, mem: &CartMem, op: u8, ss: u32, immediate: bool) {
        let Some(lhs) = self.value(mem, op, immediate) else {
            return self.undefined();
        };
        let rhs = scale(self.a, ss);
        self.a = lhs.wrapping_sub(rhs) & MASK24;
        self.flags_sub(lhs, rhs);
        self.last_flag_documented = false;
    }

    /// `9000h`/`9400h`: `sub A,A*scale,<op|imm>` — A is the first source.
    fn sub_a_first(&mut self, mem: &CartMem, op: u8, ss: u32, immediate: bool) {
        let Some(rhs) = self.value(mem, op, immediate) else {
            return self.undefined();
        };
        let lhs = scale(self.a, ss);
        self.a = lhs.wrapping_sub(rhs) & MASK24;
        self.flags_sub(lhs, rhs);
        self.last_flag_documented = false;
    }

    /// `9800h`/`9C00h`: `smul MH:ML,A,<op|imm>`, "result is signed 48bit" with "MSBs are
    /// sign-expanded".
    fn multiply(&mut self, mem: &CartMem, op: u8, immediate: bool) {
        let Some(rhs) = self.value(mem, op, immediate) else {
            return self.undefined();
        };
        let product = i64::from(sign24(self.a)).wrapping_mul(i64::from(sign24(rhs)));
        let bits = product as u64 & 0x0000_FFFF_FFFF_FFFF;
        self.mh = ((bits >> 24) & u64::from(MASK24)) as u32;
        self.ml = (bits & u64::from(MASK24)) as u32;
        // Flags: fullsnes's cell is `???`; a multiply sets none in the model.
        self.after_mul = true;
    }

    fn logic(&mut self, mem: &CartMem, op: u8, ss: u32, kind: Logic, immediate: bool) {
        let Some(rhs) = self.value(mem, op, immediate) else {
            return self.undefined();
        };
        let lhs = scale(self.a, ss);
        self.a = match kind {
            Logic::And => lhs & rhs,
            Logic::Or => lhs | rhs,
            Logic::Xor => lhs ^ rhs,
        } & MASK24;
        self.flags_nz(self.a);
        self.last_flag_documented = false;
    }

    /// `C000h`-`DC00h`: the four shifts and the rotate, all on 24 bits. Amounts of 24 or more are
    /// not documented (`UNVERIFIED:` L3), so the plain reading applies: a shift empties the
    /// register, a rotate takes the amount modulo 24.
    fn shift(&mut self, mem: &CartMem, op: u8, kind: Shift, immediate: bool) {
        let Some(amount) = self.value(mem, op, immediate) else {
            return self.undefined();
        };
        let amount = amount & 0x1F;
        let value = self.a;
        let mut carry = self.c;
        self.a = match kind {
            Shift::Shr => {
                if amount >= 24 {
                    carry = amount == 24 && value & 1 != 0;
                    0
                } else if amount == 0 {
                    value
                } else {
                    carry = value >> (amount - 1) & 1 != 0;
                    value >> amount
                }
            }
            Shift::Sar => {
                if amount >= 24 {
                    carry = amount == 24 && value & 1 != 0;
                    if value & 0x80_0000 != 0 { MASK24 } else { 0 }
                } else if amount == 0 {
                    value
                } else {
                    carry = value >> (amount - 1) & 1 != 0;
                    let shifted = (sign24(value) >> amount) as u32;
                    shifted & MASK24
                }
            }
            Shift::Ror => {
                let amount = amount % 24;
                carry = amount != 0 && value >> (amount - 1) & 1 != 0;
                if amount == 0 {
                    value
                } else {
                    ((value >> amount) | (value << (24 - amount))) & MASK24
                }
            }
            Shift::Shl => {
                if amount >= 24 {
                    carry = amount == 24 && value >> 23 & 1 != 0;
                    0
                } else if amount == 0 {
                    value
                } else {
                    carry = value >> (24 - amount) & 1 != 0;
                    value << amount & MASK24
                }
            }
        };
        self.c = carry;
        self.flags_nz(self.a);
        self.last_flag_documented = false;
    }

    /// `E000h`: `mov <op>,A`.
    fn mov_from_a(&mut self, _mem: &CartMem, op: u8) {
        let a = self.a;
        if !self.store_operand(op, a) {
            self.undefined();
        }
    }

    /// `F000h`: `xchg <op>,A`.
    fn exchange(&mut self, mem: &CartMem, op: u8) {
        let Some(other) = self.operand(mem, op) else {
            return self.undefined();
        };
        let a = self.a;
        if !self.store_operand(op, a) {
            return self.undefined();
        }
        self.a = other;
    }

    /// Sets N from bit 23 of the 24-bit result and Z from the result being zero.
    fn flags_nz(&mut self, value: u32) {
        self.n = value & 0x80_0000 != 0;
        self.z = value == 0;
    }

    /// `lhs - rhs`: N and Z from the difference, and "Carry Flag is CLEARED on borrow (ie. opposite
    /// as on 80x86 CPUs)" — so C set means the first operand was at or above the second.
    fn flags_sub(&mut self, lhs: u32, rhs: u32) {
        let difference = lhs.wrapping_sub(rhs) & MASK24;
        self.n = difference & 0x80_0000 != 0;
        self.z = difference == 0;
        self.c = lhs >= rhs;
    }

    /// The S-CPU's read of an address this chip decodes, or `None` for the board (`Chip::read`).
    ///
    /// Spec §3.3. Every branch catches the chip up to `now` first, so the S-CPU never sees a port
    /// from before its own access (spec §3.5).
    pub fn read(&mut self, mem: &mut CartMem, addr: Addr, now: u64, open_bus: u8) -> Option<u8> {
        let class = self.classify(addr);
        if matches!(class, Class::None) {
            return None;
        }
        self.catch_up(mem, now);
        match class {
            Class::None => None,
            Class::Ram(at) => Some(self.ram[at]),
            Class::Port(at) => Some(self.port[at]),
            // "Status (bit6=busy...)". The other bits are not documented.
            Class::Status => Some(if self.busy { 0x40 } else { 0x00 }),
            Class::Vector(at) | Class::Exception(at) => {
                if class_is_exception(addr) && !self.busy {
                    return None;
                }
                Some(self.vector[at])
            }
            Class::Register(index, byte) => Some((self.r[index] >> (8 * byte)) as u8),
            Class::SramArea => Some(0x00),
            // "treated as unclaimed (open bus)" (spec §2.2): the bus's own latch, not ROM bytes.
            Class::Unclaimed => Some(open_bus),
            // "disabled when CX4 is busy": the chip has the bus, so the S-CPU reads the latch.
            Class::Rom => {
                if !self.busy {
                    return None;
                }
                self.ledger.l8_open_bus_rom_reads += 1;
                Some(open_bus)
            }
        }
    }

    /// The S-CPU's write: `true` when the chip took the store (spec §3.3).
    pub fn write(&mut self, mem: &mut CartMem, addr: Addr, value: u8, now: u64) -> bool {
        let class = self.classify(addr);
        if matches!(class, Class::None) {
            return false;
        }
        self.catch_up(mem, now);
        match class {
            Class::Ram(at) => self.ram[at] = value,
            Class::Port(at) => self.port_write(mem, at, value),
            // A store to the status port is taken and changes nothing.
            Class::Status => {}
            Class::Vector(at) => self.vector[at] = value,
            Class::Register(index, byte) => {
                let mask = 0xFFu32 << (8 * byte);
                self.r[index] = (self.r[index] & !mask) | (u32::from(value) << (8 * byte));
            }
            Class::SramArea | Class::Unclaimed | Class::Exception(_) | Class::Rom | Class::None => {
                return false;
            }
        }
        true
    }

    /// The debugger's side-effect-free view: the bytes a read would answer, with no catch-up.
    ///
    /// There is no open bus on this path, so an unclaimed address answers `None` and the board's
    /// decode shows through; a busy ROM window likewise shows the image, which is what a debugger
    /// wants to look at.
    pub fn peek(&self, _mem: &CartMem, addr: Addr) -> Option<u8> {
        match self.classify(addr) {
            Class::None | Class::Unclaimed | Class::Rom => None,
            Class::Ram(at) => Some(self.ram[at]),
            Class::Port(at) => Some(self.port[at]),
            Class::Status => Some(if self.busy { 0x40 } else { 0x00 }),
            Class::Vector(at) | Class::Exception(at) => Some(self.vector[at]),
            Class::Register(index, byte) => Some((self.r[index] >> (8 * byte)) as u8),
            Class::SramArea => Some(0x00),
        }
    }

    /// `tick`: the master clock is the only clock (spec §3.5).
    pub fn tick(&mut self, mem: &mut CartMem, master_ticks: u32) {
        self.now_seen += u64::from(master_ticks);
        self.acc += u64::from(master_ticks) * NUM;
        self.run(mem);
    }

    /// The chip returns to power-on: registers, flags, stack, busy, the port bytes and the 3 KiB
    /// are zeros; the data ROM stays (spec §3.4). `UNVERIFIED:` L11 for the RAM's power-on value.
    pub fn reset(&mut self, _mem: &mut CartMem) {
        let ledger = std::mem::take(&mut self.ledger);
        *self = Cx4::power_on(self.data_rom, self.firmware_crc32);
        self.ledger = ledger;
    }

    /// One store to `$7F40-$7F52`, with the three rows that have an effect.
    fn port_write(&mut self, mem: &CartMem, at: usize, value: u8) {
        self.port[at] = value;
        match at {
            // "DMA start (write 00h to transfer direction SNES-to-CX4)".
            0x07 => {
                if value == 0 {
                    self.start_dma(mem);
                } else {
                    // `UNVERIFIED:` L9: any other direction does not transfer.
                    self.ledger.l9_dma_bad_direction += 1;
                }
            }
            // "Program ROM Instruction Pointer (PC/2), starts execution".
            0x0F => {
                if self.busy {
                    // `UNVERIFIED:` L6: a start while running is stored and does not restart.
                    self.ledger.l6_start_while_busy += 1;
                } else {
                    self.start_command();
                }
            }
            // `$7F48` ("maybe cache load/on/off?"), `$7F4C` ("soft_reset? maybe flush_cache?") and
            // `$7F50-$7F52`: stored, no effect modelled (`UNVERIFIED:` L6).
            0x08 | 0x0C | 0x10 | 0x11 | 0x12 => self.ledger.l6_unknown_port_writes += 1,
            _ => {}
        }
    }

    fn start_command(&mut self) {
        self.pc = self.port[0x0F];
        self.prg_page = self.page_register();
        self.busy = true;
        self.steps_this_command = 0;
        self.ledger.commands += 1;
        if self.ledger.first_command_frame.is_none() {
            let frame = u64::from(crate::MASTER_TICKS_PER_FRAME);
            self.ledger.first_command_frame = Some(self.now_seen / frame);
        }
    }

    /// A `$7F47` write of `00h`: the bytes move now, the busy bit lasts one chip cycle per byte
    /// (`UNVERIFIED:` L1 for the rate).
    fn start_dma(&mut self, mem: &CartMem) {
        let source =
            u32::from(self.port[0]) | u32::from(self.port[1]) << 8 | u32::from(self.port[2]) << 16;
        let length = u32::from(self.port[3]) | u32::from(self.port[4]) << 8;
        let destination = u16::from(self.port[5]) | u16::from(self.port[6]) << 8;
        for i in 0..length {
            let byte = self.rom_byte(mem, source.wrapping_add(i) & MASK24);
            let at = destination.wrapping_add(i as u16).wrapping_sub(0x6000);
            if usize::from(at) < RAM_BYTES {
                self.ram[usize::from(at)] = byte;
            } else {
                // `UNVERIFIED:` L9: a destination past the 3 KiB drops the byte.
                self.ledger.l9_dma_dropped_bytes += 1;
            }
        }
        self.ledger.l7_dma_started += 1;
        self.dma_debt = length;
        if length > 0 {
            self.busy = true;
        }
    }

    /// The chip-kind rows of spec §3.7.
    pub fn save_state(&self, w: &mut StateWriter) {
        for value in [
            self.a,
            self.mh,
            self.ml,
            self.ext_dta,
            self.ext_ptr,
            self.rom_dta,
            self.ram_dta,
            self.ram_ptr,
        ] {
            w.u32(value);
        }
        for value in self.r {
            w.u32(value);
        }
        w.bool(self.n);
        w.bool(self.z);
        w.bool(self.c);
        w.u16(self.prg_page);
        w.u8(self.pc);
        w.u8(self.depth);
        for frame in self.stack {
            w.u16(frame.page);
            w.u8(frame.pc);
        }
        w.bool(self.busy);
        w.bool(self.ext_pending);
        w.u8(self.ext_byte);
        w.u32(self.dma_debt);
        w.bytes(&self.port);
        w.bytes(&self.vector);
        w.bytes(&self.ram);
        w.u64(self.acc);
        // Not in §3.7's list, and it has to be here: `acc` is only meaningful against the master
        // time the chip has seen, and a state loaded mid-command would otherwise run a burst of
        // the frames it was "behind". `Bus::master` is in the state, so this is the same clock.
        w.u64(self.now_seen);
        w.u32(self.firmware_crc32);
    }

    /// Reads the rows back; a depth the stack cannot hold, or a different data-ROM file, is
    /// `BadValue` (spec §3.7).
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        self.a = r.u32()? & MASK24;
        self.mh = r.u32()? & MASK24;
        self.ml = r.u32()? & MASK24;
        self.ext_dta = r.u32()? & MASK24;
        self.ext_ptr = r.u32()? & MASK24;
        self.rom_dta = r.u32()? & MASK24;
        self.ram_dta = r.u32()? & MASK24;
        self.ram_ptr = r.u32()? & MASK24;
        for slot in &mut self.r {
            *slot = r.u32()? & MASK24;
        }
        self.n = r.bool()?;
        self.z = r.bool()?;
        self.c = r.bool()?;
        self.prg_page = r.u16()?;
        self.pc = r.u8()?;
        let depth = r.u8()?;
        if usize::from(depth) > STACK_FRAMES {
            return Err(StateError::BadValue);
        }
        self.depth = depth;
        for slot in &mut self.stack {
            slot.page = r.u16()?;
            slot.pc = r.u8()?;
        }
        self.busy = r.bool()?;
        self.ext_pending = r.bool()?;
        self.ext_byte = r.u8()?;
        self.dma_debt = r.u32()?;
        r.bytes_into(&mut self.port)?;
        r.bytes_into(&mut self.vector)?;
        r.bytes_into(&mut self.ram)?;
        self.acc = r.u64()?;
        self.now_seen = r.u64()?;
        if r.u32()? != self.firmware_crc32 {
            return Err(StateError::BadValue);
        }
        Ok(())
    }

    /// What the S-CPU's address decodes to on this board (spec §3.3).
    fn classify(&self, addr: Addr) -> Class {
        let bank = addr.bank();
        let offset = addr.offset();
        if matches!(bank, 0x00..=0x3F | 0x80..=0xBF) {
            return match offset {
                0x6000..=0x6BFF => Class::Ram(usize::from(offset - 0x6000)),
                0x6C00..=0x7F3F => Class::Unclaimed,
                0x7F40..=0x7F52 => Class::Port(usize::from(offset - 0x7F40)),
                0x7F53..=0x7F5D => Class::Unclaimed,
                0x7F5E => Class::Status,
                0x7F5F..=0x7F69 => Class::Unclaimed,
                0x7F6A..=0x7F6B => Class::Vector(usize::from(offset - 0x7F6A)),
                0x7F6C..=0x7F6D => Class::Unclaimed,
                0x7F6E..=0x7F6F => Class::Vector(usize::from(offset - 0x7F6A)),
                0x7F70..=0x7F7F => Class::Unclaimed,
                0x7F80..=0x7FAF => {
                    let at = usize::from(offset - 0x7F80);
                    Class::Register(at / 3, at % 3)
                }
                0x7FB0..=0x7FFF => Class::Unclaimed,
                // The four documented exception vectors, when the chip is busy.
                0xFFEA..=0xFFEB => Class::Exception(usize::from(offset - 0xFFEA)),
                0xFFEE..=0xFFEF => Class::Exception(usize::from(offset - 0xFFEA)),
                _ => Class::Rom,
            };
        }
        // "70-77:0000-7FFF (not installed; reads return 00h)".
        if matches!(bank, 0x70..=0x77) && offset <= 0x7FFF {
            return Class::SramArea;
        }
        Class::None
    }

    /// A fresh chip with `entries` loaded: the power-on values of spec §3.4.
    fn power_on(data_rom: [u32; DATA_ROM_ENTRIES], firmware_crc32: u32) -> Cx4 {
        Cx4 {
            a: 0,
            mh: 0,
            ml: 0,
            ext_dta: 0,
            ext_ptr: 0,
            rom_dta: 0,
            ram_dta: 0,
            ram_ptr: 0,
            r: [0; 16],
            n: false,
            z: false,
            c: false,
            prg_page: 0,
            pc: 0,
            stack: [Frame { page: 0, pc: 0 }; STACK_FRAMES],
            depth: 0,
            busy: false,
            ext_pending: false,
            ext_byte: 0,
            dma_debt: 0,
            port: [0; PORT_BYTES],
            vector: [0; VECTOR_BYTES],
            ram: [0; RAM_BYTES],
            acc: 0,
            now_seen: 0,
            data_rom,
            firmware_crc32,
            ledger: Ledger::default(),
            last_flag_documented: false,
            after_mul: false,
            steps_this_command: 0,
            bad_ram_index: 0,
        }
    }
}

/// The address classes of spec §3.3.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Not this chip's: the board decode answers.
    None,
    Ram(usize),
    Port(usize),
    Status,
    Vector(usize),
    Exception(usize),
    Register(usize, usize),
    SramArea,
    Unclaimed,
    Rom,
}

/// True when `addr` is one of the four exception-vector bytes (they answer only while busy).
fn class_is_exception(addr: Addr) -> bool {
    matches!(addr.offset(), 0xFFEA..=0xFFEB | 0xFFEE..=0xFFEF)
}

#[derive(Clone, Copy)]
enum Logic {
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy)]
enum Shift {
    Shr,
    Sar,
    Ror,
    Shl,
}

/// `ss` (bits 9-8) scales the A operand before the operation: A, A*2, A*100h or A*10000h.
fn scale(a: u32, ss: u32) -> u32 {
    let scaled = match ss {
        0 => a,
        1 => a << 1,
        2 => a << 8,
        _ => a << 16,
    };
    scaled & MASK24
}

/// A 24-bit value as the signed number it is: the multiply's two operands are signed 24-bit.
fn sign24(value: u32) -> i32 {
    ((value << 8) as i32) >> 8
}

/// The `movb` byte selectors: `lsb`, `mid`, `msb`, and fullsnes's `?`.
fn lane_shift(lane: u16) -> Option<u32> {
    match lane {
        0 => Some(0),
        1 => Some(8),
        2 => Some(16),
        _ => None,
    }
}
