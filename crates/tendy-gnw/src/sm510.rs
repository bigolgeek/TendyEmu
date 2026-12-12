// Ported from MAME (BSD-3-Clause), commit f34f02505e32c1993c6a782b6814232cbfc74e36; upstream path src/devices/cpu/sm510.
// license:BSD-3-Clause
// copyright-holders:hap
//! The Sharp SM510: a 4-bit MCU with 2,048 or 4,096 bytes of program ROM, 128 nibbles of RAM, a
//! two-level stack, a 12-bit program counter and a one-bit beeper pin (`03-game-and-watch.md` §2).
//!
//! This file is two things, because the two parts are one machine: the SM510 core below, and the
//! SM511's instruction table beside it. The SM511 is the same CPU, RAM, stack and LCD wiring with
//! a melody controller and its own opcode slots (`sm511.rs` is the controller and the façade).
//!
//! The core is a hand port of MAME's SM510 — `sm510.cpp` with the base and opcode files it is
//! built on — keeping the instruction table, the program-counter LFSR, the RAM addressing (BM/BL
//! and the one-instruction BM high bit SBM sets), the long jump and call encodings and the LCD
//! driver's row arithmetic. Three things differ, for the same reasons as the SM5A core:
//!
//! - There is no LCD timer and no divider timer. The divider advances with the machine cycles
//!   this core runs (`tick`), not on a wall clock of its own.
//! - The picture is not pushed out pin by pin: [`Sm510::latch`] copies the 32 LCD-RAM nibbles
//!   (addresses 0x60-0x7f) and the display enable, and the renderer reads that.
//! - The bs output — the bleeder/blink pins the L and FC registers drive — is not wired to any
//!   panel in this build, so ATL and ATFC decode, cost their cycle and change nothing.
//!
//! Time: the same 32.768 kHz crystal as the SM5A, two crystal clocks to a machine cycle and 273
//! cycles to a 60 Hz frame (`03-game-and-watch.md` §5).

use crate::CLOCKS_PER_CYCLE;
use crate::display::Segments;
use crate::sm511::Melody;
use crate::state;

/// Program-ROM sizes an SM510 dump may be, in bytes (`03-game-and-watch.md` §3.1).
pub const ROM_SIZES: [usize; 2] = [2048, 4096];
/// The widest program ROM an SM510 dump may be: Donkey Kong is one of these.
pub const ROM_BYTES: usize = 4096;
/// RAM nibbles: eight banks of sixteen.
pub const RAM_CELLS: usize = 128;
/// Segment columns: 0x60-0x6f are the a-side sixteen, 0x70-0x7f the b-side sixteen.
pub const COLUMNS: usize = 32;
/// Segment pins on the part: every column's four commons.
pub const PINS: usize = COLUMNS * 4;
/// First LCD-RAM address; the sixteen nibbles from here are the a-side columns.
pub const LCD_RAM: u8 = 0x60;
/// Return addresses the stack holds.
const STACK_LEVELS: usize = 2;

/// Which part this core is running. The two share every register, the RAM and LCD decoding, the
/// counter shift register and the branch encodings; they differ in the instruction table and in
/// what the R pin carries (`sm510op.cpp` and `sm511.cpp`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// The SM510: 2,048 or 4,096 bytes of ROM, R pins driven by ATR.
    Sm510,
    /// The SM511: 4,096 bytes of ROM, the melody controller, 8 kHz machine cycles out of reset.
    Sm511,
}

/// The SM510's picture: its LCD RAM, one nibble per segment column with bit c the c-th common,
/// and the display enable — BP bit 0, which BDC clears while the bleeder current is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latch {
    /// One nibble per segment column: the a-side's sixteen, then the b-side's.
    pub columns: [u8; COLUMNS],
    /// False while the program has the display switched off; nothing lights.
    pub on: bool,
}

impl Segments for Latch {
    /// A pin is one bit of one column: column 0's four commons first, then column 1's.
    fn lit(&self, pin: u8) -> bool {
        if !self.on {
            return false;
        }
        let column = pin as usize / 4;
        let common = pin % 4;
        column < COLUMNS && self.columns[column] >> common & 1 != 0
    }
}

/// An SM510 and its program ROM.
pub struct Sm510 {
    rom: [u8; ROM_BYTES],
    /// The image's size mask: a 2,048-byte dump is two pages, so its upper pages mirror them.
    rom_mask: usize,
    ram: [u8; RAM_CELLS],
    pc: u16,
    prev_pc: u16,
    op: u16,
    prev_op: u16,
    param: u8,
    acc: u8,
    bl: u8,
    bm: u8,
    bmask: u8,
    c: u8,
    skip: bool,
    w: u8,
    r: u8,
    r_out: u8,
    bp: u8,
    bc: bool,
    stack: [u16; STACK_LEVELS],
    div: u16,
    gamma: u8,
    k: u8,
    ba: bool,
    b: bool,
    ext_wakeup: bool,
    halt: bool,
    illegal: u32,
    /// Which instruction table, R-pin source and clock divisor this core is running.
    part: Part,
    /// Crystal clocks one machine cycle advances: 2 on an SM510, 4 or 2 on an SM511.
    clk_div: u8,
    /// The melody controller, on an SM511 with a melody image to hand.
    melody: Option<Melody>,
}

impl Sm510 {
    /// A powered-on SM510 running `rom`, which must be one 2,048- or 4,096-byte dump.
    pub fn new(rom: &[u8]) -> Result<Sm510, String> {
        Self::with_part(rom, Part::Sm510, None)
    }

    /// A powered-on part of either kind. The SM511 needs its own constructor in `sm511.rs`, so
    /// that the melody image's rules live with the controller.
    pub(crate) fn with_part(
        rom: &[u8],
        part: Part,
        melody: Option<Melody>,
    ) -> Result<Sm510, String> {
        if part == Part::Sm510 && !ROM_SIZES.contains(&rom.len()) {
            return Err(format!(
                "an SM510 dump is 2,048 or 4,096 bytes, this one is {}",
                rom.len()
            ));
        }
        if part == Part::Sm511 && rom.len() != crate::sm511::ROM_BYTES {
            return Err(format!(
                "an SM511 program ROM is 4,096 bytes, this one is {}",
                rom.len()
            ));
        }
        let mut core = Sm510 {
            rom: [0; ROM_BYTES],
            rom_mask: rom.len() - 1,
            ram: [0; RAM_CELLS],
            pc: 0,
            prev_pc: 0,
            op: 0,
            prev_op: 0,
            param: 0,
            acc: 0,
            bl: 0,
            bm: 0,
            bmask: 0,
            c: 0,
            skip: false,
            w: 0,
            r: 0,
            r_out: 0,
            bp: 0,
            bc: false,
            stack: [0; STACK_LEVELS],
            div: 0,
            gamma: 0,
            k: 0,
            ba: false,
            b: false,
            ext_wakeup: false,
            halt: false,
            illegal: 0,
            part,
            clk_div: CLOCKS_PER_CYCLE as u8,
            melody,
        };
        core.rom[..rom.len()].copy_from_slice(rom);
        core.reset();
        Ok(core)
    }

    /// The ACL pin (`03-game-and-watch.md` §4): the reset button, not a pad key. The program
    /// counter starts at the part's reset vector, 0xdc0, and the LCD comes up switched on.
    pub fn reset(&mut self) {
        self.skip = false;
        self.halt = false;
        self.bmask = 0;
        self.op = 0;
        self.prev_op = 0;
        self.reset_vector();
        self.prev_pc = self.pc;
        // The LCD starts on: BP = 1, the bleeder off, the R pins low.
        self.bp = 1;
        self.bc = false;
        self.r = 0;
        self.r_out = 0;
        // The SM511 comes out of reset at 8 kHz — four crystal clocks to a machine cycle — with
        // the melody switched off (`sm511.cpp`'s device_reset).
        if self.part == Part::Sm511 {
            if let Some(melody) = &mut self.melody {
                melody.quiet();
            }
            self.clk_div = 4;
        }
    }

    /// Runs until at least `cycles` machine cycles are spent and returns how many it spent: the
    /// last instruction is never cut in half, so it can run one cycle past the budget.
    pub fn run_cycles(&mut self, cycles: u32) -> u32 {
        let mut spent = 0;
        while spent < cycles {
            if self.halt {
                // Halted, the crystal still runs: the divider keeps counting, and the 1 Hz 1S
                // edge or a key press wakes the MCU.
                self.tick(1);
                spent += 1;
                if self.ext_wakeup || self.gamma != 0 {
                    self.interrupt();
                }
                continue;
            }
            let cost = self.step();
            self.tick(cost);
            spent += cost;
        }
        spent
    }

    /// Fetches and runs one instruction, returning the machine cycles it cost.
    fn step(&mut self) -> u32 {
        self.prev_op = self.op;
        self.prev_pc = self.pc;
        self.op = self.rom_read(self.pc) as u16;
        self.increment_pc();
        let mut cost = 1;
        // LBL and every 0x7x long jump or call carry a second byte; the SM511's table adds the
        // melody prefix, PRE and its own TML to that list.
        if self.op_argument() {
            cost += 1;
            self.param = self.rom_read(self.pc);
            self.increment_pc();
        }
        if self.skip {
            self.skip = false;
            self.op = 0; // a skipped opcode executes as SKIP
        } else {
            cost += self.execute_one();
        }
        cost
    }

    /// The instruction table this part runs. The two parts are the same machine, so only the
    /// table, the melody ops and the clock divisor differ.
    fn execute_one(&mut self) -> u32 {
        let cost = if self.part == Part::Sm511 {
            self.execute_one_sm511()
        } else {
            self.execute_one_sm510()
        };
        // BM's high bit is only valid for one instruction, and SBM is the instruction that arms
        // it (`03-game-and-watch.md` §2: eight RAM banks). Both parts carry SBM in slot 0x02.
        self.bmask = if self.op == 0x02 { 0x40 } else { 0 };
        cost
    }

    /// True when the opcode at `self.op` carries a second byte (`op_argument()` in
    /// `sm510op.cpp`, overridden by `sm511.cpp`).
    fn op_argument(&self) -> bool {
        match self.part {
            Part::Sm510 => self.op == 0x5f || (self.op & 0xf0) == 0x70,
            Part::Sm511 => {
                (0x5f..=0x61).contains(&self.op)
                    || (self.op & 0xf0) == 0x70
                    || (self.op & 0xfc) == 0x68
            }
        }
    }

    /// The SM510's instruction table, flattened: every opcode decodes, and the ones the part
    /// does not have count as illegal. Returns the extra cycles the instruction costs beyond
    /// its fetch: only TM, which reads a pointer byte from page 0.
    fn execute_one_sm510(&mut self) -> u32 {
        let mut cost = 0;
        match self.op as u8 {
            0x00 => {} // SKIP
            0x01 => self.op_atbp(),
            0x02 => {} // SBM: the BM high bit is applied below, for this instruction only
            0x03 => self.op_atpl(),
            0x04..=0x07 => self.op_rm(),
            0x08 => self.op_add(),
            0x09 => self.op_add11(),
            0x0a => self.op_coma(),
            0x0b => self.op_exbla(),
            0x0c..=0x0f => self.op_sm(),
            0x10..=0x13 => self.op_exc(),
            0x14..=0x17 => self.op_exci(),
            0x18..=0x1b => self.op_lda(),
            0x1c..=0x1f => self.op_excd(),
            0x20..=0x2f => self.op_lax(),
            0x30..=0x3f => self.op_adx(),
            0x40..=0x4f => self.op_lb(),
            0x51 => self.op_tb(),
            0x52 => self.op_tc(),
            0x53 => self.op_tam(),
            0x54..=0x57 => self.op_tmi(),
            0x58 => self.op_tis(),
            0x59 => {} // ATL: the bs output, which no panel in this build wires
            0x5a => self.op_ta0(),
            0x5b => self.op_tabl(),
            0x5d => self.op_cend(),
            0x5e => self.op_tal(),
            0x5f => self.op_lbl(),
            0x60 => {} // ATFC: the bs output's second register, likewise unwired
            0x61 => self.op_atr(),
            0x62 => self.op_wr(),
            0x63 => self.op_ws(),
            0x64 => self.op_incb(),
            0x65 => self.op_idiv(),
            0x66 => self.op_rc(),
            0x67 => self.op_sc(),
            0x68 => self.op_tf1(),
            0x69 => self.op_tf4(),
            0x6a => self.op_kta(),
            0x6b => self.op_rot(),
            0x6c => self.op_decb(),
            0x6d => self.op_bdc(),
            0x6e => self.op_rtn0(),
            0x6f => self.op_rtn1(),
            0x70..=0x7b => self.op_tl(),
            0x7c..=0x7f => self.op_tml(),
            0x80..=0xbf => self.op_t(),
            0xc0..=0xff => {
                cost += 1;
                self.op_tm();
            }
            // 0x50, 0x59, 0x5c: the part has no such instruction.
            _ => self.op_illegal(),
        }
        cost
    }

    /// The SM511's instruction table (`sm511.cpp`'s `execute_one`): the same 256 slots, with the
    /// melody controller where the SM510 keeps TF1/TF4/KTA/ROT, the bs-register writes moved to
    /// the extended page, and DTA/ATX/PTW/CEND/CLKHI/CLKLO in their own slots. Every opcode
    /// decodes; an extended byte the part does not drive is illegal.
    fn execute_one_sm511(&mut self) -> u32 {
        let mut cost = 0;
        match self.op as u8 {
            0x00 => self.op_rot(),
            0x01 => self.op_dta(),
            0x02 => {} // SBM: the BM high bit is applied by `execute_one`
            0x03 => self.op_atpl(),
            0x04..=0x07 => self.op_rm(),
            0x08 => self.op_add(),
            0x09 => self.op_add11(),
            0x0a => self.op_coma(),
            0x0b => self.op_exbla(),
            0x0c..=0x0f => self.op_sm(),
            0x10..=0x13 => self.op_exc(),
            0x14..=0x17 => self.op_exci(),
            0x18..=0x1b => self.op_lda(),
            0x1c..=0x1f => self.op_excd(),
            0x20..=0x2f => self.op_lax(),
            0x30..=0x3f => self.op_adx(),
            0x40..=0x4f => self.op_lb(),
            0x50 => self.op_kta(),
            0x51 => self.op_tb(),
            0x52 => self.op_tc(),
            0x53 => self.op_tam(),
            0x54..=0x57 => self.op_tmi(),
            0x58 => self.op_tis(),
            0x59 => {} // ATL: the bs output, which no panel in this build wires
            0x5a => self.op_ta0(),
            0x5b => self.op_tabl(),
            0x5c => {} // ATX: the bs output's X register, likewise unwired
            0x5d => self.op_cend(),
            0x5e => self.op_tal(),
            0x5f => self.op_lbl(),
            0x60 => self.op_sm511_prefix(),
            0x61 => self.op_pre(),
            0x62 => self.op_wr(),
            0x63 => self.op_ws(),
            0x64 => self.op_incb(),
            0x65 => self.op_idiv(),
            0x66 => self.op_rc(),
            0x67 => self.op_sc(),
            0x68..=0x6b => self.op_tml(),
            0x6c => self.op_decb(),
            0x6d => self.op_ptw(),
            0x6e => self.op_rtn0(),
            0x6f => self.op_rtn1(),
            0x70..=0x7f => self.op_tl(),
            0x80..=0xbf => self.op_t(),
            0xc0..=0xff => {
                cost += 1;
                self.op_tm();
            }
        }
        cost
    }

    /// The 0x60 prefix: eight extended instructions, and any other second byte is illegal
    /// (`sm511.cpp`'s second switch, which the SM510 does not have at all).
    fn op_sm511_prefix(&mut self) {
        match self.param {
            0x30 => self.op_rme(),
            0x31 => self.op_sme(),
            0x32 => self.op_tmel(),
            0x33 => {} // ATFC: the bs output, unwired like ATL and ATX
            0x34 => self.op_bdc(),
            0x35 => self.op_atbp(),
            0x36 => self.op_clkhi(),
            0x37 => self.op_clklo(),
            _ => self.op_illegal(),
        }
    }

    // -- the melody controller (SM511 only) --------------------------------------------------

    /// The melody controller, when a melody image is loaded.
    pub fn melody(&self) -> Option<&Melody> {
        self.melody.as_ref()
    }

    /// The machine cycles one crystal clock advances: two on an SM510, four or two on an SM511.
    pub fn clocks_per_cycle(&self) -> u8 {
        self.clk_div
    }

    /// PRE x: point the melody at ROM byte x and restart its note.
    fn op_pre(&mut self) {
        if let Some(melody) = &mut self.melody {
            melody.preset(self.param);
        }
    }

    /// SME: melody output on.
    fn op_sme(&mut self) {
        if let Some(melody) = &mut self.melody {
            melody.enable();
        }
    }

    /// RME: melody output off, the tone stops at once.
    fn op_rme(&mut self) {
        if let Some(melody) = &mut self.melody {
            melody.disable();
        }
    }

    /// TMEL: skip the next instruction when the melody has played a stop command, and clear
    /// that flag either way.
    fn op_tmel(&mut self) {
        if let Some(melody) = &mut self.melody {
            self.skip = melody.take_stop();
        }
    }

    /// DTA: the four bits of the divider that a program uses as a random source.
    fn op_dta(&mut self) {
        self.acc = (self.div >> 11 & 0xf) as u8;
    }

    /// CLKHI: a 16 kHz machine cycle.
    fn op_clkhi(&mut self) {
        self.clk_div = 2;
    }

    /// CLKLO: an 8 kHz machine cycle, the part's reset state.
    fn op_clklo(&mut self) {
        self.clk_div = 4;
    }

    /// PTW: latch W to the S strobes. No panel in this build reads them, so this costs its cycle
    /// and leaves the register alone, the same treatment ATL and ATFC get.
    fn op_ptw(&mut self) {}

    // -- buses and time ---------------------------------------------------------------------

    /// A program byte as the image holds it; reads past its end wrap to its start.
    fn rom_read(&self, addr: u16) -> u8 {
        self.rom[addr as usize & self.rom_mask]
    }

    /// A program byte as the CPU reads it, mirrors included.
    pub fn rom(&self, addr: u16) -> u8 {
        self.rom_read(addr)
    }

    /// The RAM cell the address register selects: BM's three bits are the bank, BL the row.
    fn ram_index(&self) -> usize {
        (self.bmask | (self.bm << 4) | self.bl) as usize & (RAM_CELLS - 1)
    }

    /// The four bits of RAM an address selects.
    pub fn ram(&self, addr: u8) -> u8 {
        self.ram[addr as usize & (RAM_CELLS - 1)]
    }

    /// Writes four bits of RAM, for a state load or a test setup.
    pub fn write_ram(&mut self, addr: u8, value: u8) {
        self.ram[addr as usize & (RAM_CELLS - 1)] = value & 0xf;
    }

    fn tick(&mut self, cycles: u32) {
        // The divider counts crystal clocks — two to a machine cycle on an SM510, four or two on
        // an SM511 — and wraps once a second. The SM511's melody controller is clocked off the
        // divider's seventh bit, so it moves once per crystal clock, not once per instruction.
        for _ in 0..cycles * u32::from(self.clk_div) {
            self.div = (self.div + 1) & 0x7fff;
            if self.div == 0 {
                self.gamma |= 1;
            }
            if self.part == Part::Sm511 {
                self.clock_melody();
            }
        }
    }

    fn interrupt(&mut self) {
        self.halt = false;
        self.wakeup_vector();
    }

    fn reset_vector(&mut self) {
        self.do_branch(3, 7, 0);
    }

    fn wakeup_vector(&mut self) {
        self.do_branch(1, 0, 0);
    }

    // -- registers --------------------------------------------------------------------------

    fn increment_pc(&mut self) {
        // PL, the low six bits, is the same linear-feedback shift register the SM5A uses; PU and
        // PM are the two high fields and are untouched here, so 0x3f is never visited.
        const PAGE: u16 = 0x3f;
        let feed = if ((self.pc >> 1) ^ self.pc) & 1 != 0 {
            0
        } else {
            (PAGE >> 1) ^ PAGE
        };
        self.pc = feed | ((self.pc >> 1) & (PAGE >> 1)) | (self.pc & !PAGE);
    }

    /// A 12-bit address from a page (PU), a 0x40 slot (PM) and the within-slot bits (PL).
    fn do_branch(&mut self, pu: u8, pm: u8, pl: u8) {
        self.pc = ((pu as u16) << 10 | ((pm as u16) << 6 & 0x3c0) | (pl as u16 & 0x3f)) & 0xfff;
    }

    fn push_stack(&mut self) {
        for level in (1..STACK_LEVELS).rev() {
            self.stack[level] = self.stack[level - 1];
        }
        self.stack[0] = self.pc;
    }

    fn pop_stack(&mut self) {
        self.pc = self.stack[0] & 0xfff;
        for level in 0..STACK_LEVELS - 1 {
            self.stack[level] = self.stack[level + 1];
        }
    }

    fn ram_r(&self) -> u8 {
        self.ram[self.ram_index()] & 0xf
    }

    fn ram_w(&mut self, data: u8) {
        let at = self.ram_index();
        self.ram[at] = data & 0xf;
    }

    fn bitmask(&self) -> u8 {
        1 << (self.op as u8 & 3)
    }

    /// The R pin: on an SM510 it is a direct output and R1/R2 follow ACC, not the divider; on an
    /// SM511 the melody controller owns it (`sm511.cpp`'s `clock_melody`), and it stays low while
    /// no melody image is loaded.
    fn clock_melody(&mut self) {
        if self.part == Part::Sm511 {
            if let Some(melody) = &mut self.melody {
                self.r_out = melody.clock(self.div);
            }
            return;
        }
        self.r_out = self.r & 3;
    }

    // -- RAM address instructions -----------------------------------------------------------

    fn op_lb(&mut self) {
        // LB x: load part of the RAM address register, keeping BM's high bit.
        let op = self.op as u8;
        self.bm = (self.bm & 4) | (op & 3);
        self.bl = (op >> 2 & 3) | if op & 0xc != 0 { 0xc } else { 0 };
    }

    fn op_lbl(&mut self) {
        // LBL xy: load the whole RAM address register from the immediate byte.
        self.bl = self.param & 0xf;
        self.bm = (self.param & 0x7f) >> 4;
    }

    fn op_exbla(&mut self) {
        std::mem::swap(&mut self.acc, &mut self.bl);
    }

    fn op_incb(&mut self) {
        // INCB: the SM510 skips when BL wraps past 0xf, not past 7 as the SM5A does.
        self.bl = (self.bl + 1) & 0xf;
        self.skip = self.bl == 0;
    }

    fn op_decb(&mut self) {
        self.bl = (self.bl.wrapping_sub(1)) & 0xf;
        self.skip = self.bl == 0xf;
    }

    // -- ROM address instructions -----------------------------------------------------------

    fn op_atpl(&mut self) {
        // ATPL: load the low nibble of the program counter from ACC.
        self.pc = (self.prev_pc & !0xf) | self.acc as u16;
    }

    fn op_t(&mut self) {
        // T x: jump within the current 0x40 slot — the SM5A's TR, without a page register.
        self.pc = (self.pc & !0x3f) | (self.op & 0x3f);
    }

    fn op_tl(&mut self) {
        // TL xyz: long jump; the page is the parameter's top two bits.
        self.do_branch(self.param >> 6 & 3, self.op as u8 & 0xf, self.param & 0x3f);
    }

    fn op_tml(&mut self) {
        // TML xyz: long call, with only two page bits from the opcode.
        self.push_stack();
        self.do_branch(self.param >> 6 & 3, self.op as u8 & 3, self.param & 0x3f);
    }

    fn op_tm(&mut self) {
        // TM x: indirect call; the pointer is a byte in page 0, at the opcode's low six bits.
        self.push_stack();
        let pointer = self.rom_read(self.op & 0x3f);
        self.do_branch(pointer >> 6 & 3, 4, pointer & 0x3f);
    }

    fn op_rtn0(&mut self) {
        self.pop_stack();
    }

    fn op_rtn1(&mut self) {
        self.pop_stack();
        self.skip = true;
    }

    // -- data transfer ----------------------------------------------------------------------

    fn op_exc(&mut self) {
        let acc = self.acc;
        self.acc = self.ram_r();
        self.ram_w(acc);
        self.bm ^= self.op as u8 & 3;
    }

    fn op_exci(&mut self) {
        self.op_exc();
        self.op_incb();
    }

    fn op_excd(&mut self) {
        self.op_exc();
        self.op_decb();
    }

    fn op_lda(&mut self) {
        self.acc = self.ram_r();
        self.bm ^= self.op as u8 & 3;
    }

    fn op_lax(&mut self) {
        // Two LAX in a row are one: the second of a pair is a no-op.
        if (self.op & !0xf) != (self.prev_op & !0xf) {
            self.acc = self.op as u8 & 0xf;
        }
    }

    // -- LCD registers ----------------------------------------------------------------------

    fn op_atbp(&mut self) {
        self.bp = self.acc;
    }

    fn op_bdc(&mut self) {
        // BDC: the bleeder current follows the carry.
        self.bc = self.c != 0;
    }

    fn op_wr(&mut self) {
        // WR: shift a zero into the S latch.
        self.w <<= 1;
    }

    fn op_ws(&mut self) {
        // WS: shift a one into the S latch.
        self.w = self.w << 1 | 1;
    }

    // -- I/O --------------------------------------------------------------------------------

    fn op_kta(&mut self) {
        self.acc = self.k & 0xf;
    }

    fn op_atr(&mut self) {
        self.r = self.acc;
        self.clock_melody();
    }

    fn op_tb(&mut self) {
        self.skip = self.b;
    }

    fn op_tal(&mut self) {
        self.skip = self.ba;
    }

    // -- arithmetic -------------------------------------------------------------------------

    fn op_add(&mut self) {
        self.acc = (self.acc + self.ram_r()) & 0xf;
    }

    fn op_add11(&mut self) {
        // ADD11: add RAM and the carry in, carry out, skip on carry.
        self.acc += self.ram_r() + self.c;
        self.c = (self.acc >> 4) & 1;
        self.skip = self.c == 1;
        self.acc &= 0xf;
    }

    fn op_adx(&mut self) {
        // ADX x: add an immediate; x = 10 never skips, even when it carries.
        let x = self.op as u8 & 0xf;
        self.acc += x;
        self.skip = x != 10 && (self.acc & 0x10) != 0;
        self.acc &= 0xf;
    }

    fn op_coma(&mut self) {
        self.acc ^= 0xf;
    }

    fn op_rot(&mut self) {
        // ROT: rotate ACC right through the carry; the SM5A has no equivalent.
        let out = self.acc & 1;
        self.acc = (self.acc >> 1) | (self.c << 3);
        self.c = out;
    }

    fn op_rc(&mut self) {
        self.c = 0;
    }

    fn op_sc(&mut self) {
        self.c = 1;
    }

    // -- tests and bit manipulation ---------------------------------------------------------

    fn op_tc(&mut self) {
        self.skip = self.c == 0;
    }

    fn op_tam(&mut self) {
        self.skip = self.acc == self.ram_r();
    }

    fn op_tmi(&mut self) {
        self.skip = (self.ram_r() & self.bitmask()) != 0;
    }

    fn op_ta0(&mut self) {
        self.skip = self.acc == 0;
    }

    fn op_tabl(&mut self) {
        self.skip = self.acc == self.bl;
    }

    fn op_tis(&mut self) {
        self.skip = self.gamma == 0;
        self.gamma = 0;
    }

    fn op_tf1(&mut self) {
        // TF1: skip while the divider's bit 14 is set.
        self.skip = (self.div & 0x4000) != 0;
    }

    fn op_tf4(&mut self) {
        // TF4: skip while the divider's bit 11 is set.
        self.skip = (self.div & 0x0800) != 0;
    }

    fn op_rm(&mut self) {
        let bit = self.bitmask();
        self.ram_w(self.ram_r() & !bit);
    }

    fn op_sm(&mut self) {
        let bit = self.bitmask();
        self.ram_w(self.ram_r() | bit);
    }

    // -- time -------------------------------------------------------------------------------

    fn op_idiv(&mut self) {
        self.div = 0;
    }

    fn op_cend(&mut self) {
        self.halt = true;
    }

    fn op_illegal(&mut self) {
        // MAME logs and carries on; we count, so a bad dump shows up in the status line.
        self.illegal += 1;
    }

    // -- what the rest of the crate reads ---------------------------------------------------

    /// The program counter.
    pub fn pc(&self) -> u16 {
        self.pc
    }

    /// The accumulator.
    pub fn acc(&self) -> u8 {
        self.acc
    }

    /// The carry flag.
    pub fn carry(&self) -> u8 {
        self.c
    }

    /// The RAM address register's low nibble.
    pub fn bl(&self) -> u8 {
        self.bl
    }

    /// The RAM address register's bank bits.
    pub fn bm(&self) -> u8 {
        self.bm
    }

    /// The S latch, the last four strobes the program shifted out.
    pub fn w(&self) -> u8 {
        self.w
    }

    /// True after CEND, until a key press or the 1 Hz edge wakes the MCU.
    pub fn halted(&self) -> bool {
        self.halt
    }

    /// The divider's low fifteen bits.
    pub fn divider(&self) -> u16 {
        self.div
    }

    /// The R pins, as the part drives them.
    pub fn r_out(&self) -> u8 {
        self.r_out
    }

    /// The piezo line: R1, high when the pin is high.
    pub fn beeper(&self) -> bool {
        self.r_out & 1 != 0
    }

    /// The number of opcodes the core did not recognise; zero for a good dump.
    pub fn illegal_ops(&self) -> u32 {
        self.illegal
    }

    /// The LCD latch as it stands, which is the picture: the 32 LCD-RAM nibbles and the display
    /// enable.
    pub fn latch(&self) -> Latch {
        let mut columns = [0u8; COLUMNS];
        columns.copy_from_slice(&self.ram[LCD_RAM as usize..LCD_RAM as usize + COLUMNS]);
        Latch {
            columns,
            on: !self.bc && self.bp & 1 != 0,
        }
    }

    /// Sets the raw input pins: K1-K4 as a nibble, and the Alpha and Beta lines. Any pressed key
    /// wakes the MCU from halt, the way the part's K inputs do (`03-game-and-watch.md` §4).
    pub fn set_inputs(&mut self, k: u8, ba: bool, b: bool) {
        self.k = k & 0xf;
        self.ba = ba;
        self.b = b;
        self.ext_wakeup = self.k != 0 || ba || b;
    }

    // -- state --------------------------------------------------------------------------------

    /// The core's own bytes in a save state: the shared register block, then the 128 RAM nibbles
    /// packed two a byte (`03-game-and-watch.md` §8; the block's table is in `state`).
    ///
    /// The latch needs no bytes of its own: the SM510's picture is LCD RAM at 0x60-0x7f, which is
    /// inside the RAM the block already carries. The ROM, its size mask and the illegal-opcode
    /// count are not part of it.
    pub const STATE_BYTES: usize = state::REGISTER_BYTES + state::packed(RAM_CELLS);

    /// What an SM511 appends to [`Sm510::STATE_BYTES`]: bit 0 of the first byte says whether a
    /// melody image is loaded, the second is the machine-cycle divisor `CLKHI`/`CLKLO` move, and
    /// the five after it are the sequencer's (`Melody::save`). Eight, so the block stays aligned.
    pub const MELODY_STATE_BYTES: usize = 8;

    /// The bytes this part's state takes. An SM511 carries the melody block whether or not it has
    /// an image, so a state's length follows from the part and nothing else.
    pub fn state_bytes(&self) -> usize {
        match self.part {
            Part::Sm510 => Self::STATE_BYTES,
            Part::Sm511 => Self::STATE_BYTES + Self::MELODY_STATE_BYTES,
        }
    }

    /// Writes the core's state, [`Sm510::state_bytes`] long.
    pub fn save_state(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.state_bytes()];
        let reg = &mut out[..state::REGISTER_BYTES];
        reg[0..2].copy_from_slice(&self.pc.to_le_bytes());
        reg[2..4].copy_from_slice(&self.prev_pc.to_le_bytes());
        reg[4..6].copy_from_slice(&self.op.to_le_bytes());
        reg[6..8].copy_from_slice(&self.prev_op.to_le_bytes());
        reg[8] = self.param;
        reg[9] = self.acc;
        reg[10] = self.bl;
        reg[11] = self.bm;
        reg[12] = self.bmask;
        reg[13] = self.c | u8::from(self.skip) << 1;
        reg[14] = self.r;
        reg[15] = self.r_out;
        reg[16] = self.bp;
        reg[17] = self.w;
        reg[18] = u8::from(self.bc);
        reg[20..22].copy_from_slice(&self.stack[0].to_le_bytes());
        reg[22..24].copy_from_slice(&self.stack[1].to_le_bytes());
        reg[24..26].copy_from_slice(&self.div.to_le_bytes());
        reg[26] = self.gamma;
        reg[27] = self.k;
        reg[28] = u8::from(self.ba)
            | u8::from(self.b) << 1
            | u8::from(self.ext_wakeup) << 2
            | u8::from(self.halt) << 3;
        state::pack(&self.ram, &mut out[state::REGISTER_BYTES..]);
        if self.part == Part::Sm511 {
            let tail = &mut out[Self::STATE_BYTES..];
            tail[0] = u8::from(self.melody.is_some());
            tail[1] = self.clk_div;
            if let Some(melody) = &self.melody {
                tail[2..7].copy_from_slice(&melody.save());
            }
        }
        out
    }

    /// Restores what [`Sm510::save_state`] wrote, or says why the bytes are not that.
    ///
    /// Every field is masked to the width the part has, so a blob written by another tool cannot
    /// index a table out of its bounds. The ROM, its size mask and the illegal-opcode count are
    /// the machine's or a diagnostic, not the state.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != self.state_bytes() {
            return Err(format!(
                "an {} state is {} bytes, this one is {}",
                match self.part {
                    Part::Sm510 => "SM510",
                    Part::Sm511 => "SM511",
                },
                self.state_bytes(),
                bytes.len()
            ));
        }
        if self.part == Part::Sm511 {
            let tail = &bytes[Self::STATE_BYTES..];
            // A state's melody block and this part's own must be the same shape: with no image
            // there is no sequencer to put its bytes back into, and a silent divergence is worse
            // than a refusal.
            if (tail[0] & 1 != 0) != self.melody.is_some() {
                return Err(format!(
                    "this state carries {}melody image, and this SM511 has {}",
                    if tail[0] & 1 != 0 { "a " } else { "no " },
                    if self.melody.is_some() { "one" } else { "none" }
                ));
            }
            self.clk_div = if tail[1] == 4 { 4 } else { 2 };
            if let Some(melody) = &mut self.melody {
                melody.load(&tail[2..7]);
            }
        }
        let reg = &bytes[..state::REGISTER_BYTES];
        self.pc = u16::from_le_bytes([reg[0], reg[1]]) & 0xfff;
        self.prev_pc = u16::from_le_bytes([reg[2], reg[3]]) & 0xfff;
        self.op = u16::from_le_bytes([reg[4], reg[5]]);
        self.prev_op = u16::from_le_bytes([reg[6], reg[7]]);
        self.param = reg[8];
        self.acc = reg[9] & 0xf;
        self.bl = reg[10] & 0xf;
        self.bm = reg[11] & 0x7;
        self.bmask = reg[12] & 0x7f;
        self.c = reg[13] & 1;
        self.skip = reg[13] & 2 != 0;
        self.r = reg[14] & 0xf;
        self.r_out = reg[15] & 0xf;
        self.bp = reg[16] & 0xf;
        self.w = reg[17] & 0xf;
        self.bc = reg[18] & 1 != 0;
        self.stack[0] = u16::from_le_bytes([reg[20], reg[21]]) & 0xfff;
        self.stack[1] = u16::from_le_bytes([reg[22], reg[23]]) & 0xfff;
        self.div = u16::from_le_bytes([reg[24], reg[25]]) & 0x7fff;
        self.gamma = reg[26] & 1;
        self.k = reg[27] & 0xf;
        self.ba = reg[28] & 1 != 0;
        self.b = reg[28] & 2 != 0;
        self.ext_wakeup = reg[28] & 4 != 0;
        self.halt = reg[28] & 8 != 0;
        state::unpack(&bytes[state::REGISTER_BYTES..], &mut self.ram);
        Ok(())
    }
}
