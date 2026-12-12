// Ported from MAME (BSD-3-Clause), commit f34f02505e32c1993c6a782b6814232cbfc74e36; upstream path src/devices/cpu/sm510.
// license:BSD-3-Clause
// copyright-holders:hap
//! The Sharp SM5A: a 4-bit MCU with 1,856 bytes of program ROM, 65 nibbles of RAM, a segment-LCD
//! latch and a one-bit beeper pin (`03-game-and-watch.md` §2, §5).
//!
//! This is a hand port of MAME's SM5A core — `sm5a.cpp` plus the SM500 and SM510 base files it is
//! built on — keeping its instruction table, program-counter LFSR, RAM decoding and latch
//! registers. Two things differ, both because our cores own their own time:
//!
//! - MAME's LCD timer and divider timer are gone. The latch is a register the renderer reads, and
//!   the divider advances with the machine cycles this core runs.
//! - The segment callback is a [`Latch`] value, because here the picture *is* the latch.
//!
//! Time: a 32.768 kHz crystal, two crystal clocks per machine cycle, so 16,384 cycles a second and
//! 546 crystal clocks (273 cycles) per 60 Hz frame (`03-game-and-watch.md` §5).

use crate::CLOCKS_PER_CYCLE;
use crate::display::Segments;
use crate::state;

/// Program-ROM size of an SM5A dump, in bytes.
pub const ROM_BYTES: usize = 0x740;
/// Output groups, four LCD segment pins each; the panel drives two rows from W and W'.
pub const GROUPS: usize = 9;
/// Segment pins on the part: nine groups of four, on each of two rows.
pub const PINS: usize = GROUPS * 4 * 2;

/// RAM banks (BM selects one of five) and rows per bank (a 4-bit BL selects 13).
const BANKS: usize = 5;
const ROWS: usize = 13;
/// Bytes the latch takes in a save state: eighteen nibbles packed two a byte, then the display
/// flag.
const LATCH_BYTES: usize = 10;
/// The SM5A keeps one return address; the SM510 (S4) keeps two.
const STACK_LEVELS: usize = 1;
/// Digits the hardware PLA lights for ACC, row-selected by BP bit 3, then the m' flag.
const DIGITS: [u8; 0x20] = [
    0xe, 0x0, 0xc, 0x8, 0x2, 0xa, 0xe, 0x2, 0xe, 0xa, 0x0, 0x0, 0x2, 0xa, 0x2, 0x2, 0xb, 0x9, 0x7,
    0xf, 0xd, 0xe, 0xe, 0xb, 0xf, 0xf, 0x4, 0x0, 0xd, 0xe, 0x4, 0x0,
];

/// The panel's source of truth: the W latch drives H1, the W' shift register drives H2, four
/// segment pins per group (`03-game-and-watch.md` §5). `on` is the display-enable flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latch {
    /// Segments on the H1 row, one nibble per output group.
    pub h1: [u8; GROUPS],
    /// Segments on the H2 row.
    pub h2: [u8; GROUPS],
    /// False while the program has the display switched off (BP bit 0); nothing lights.
    pub on: bool,
}

impl Segments for Latch {
    /// A pin is one bit of one row's nibbles: H1's 36 pins first, then H2's. The order is the
    /// renderer's, so a map's pin 0 is H1's first segment (`display::Pin`).
    fn lit(&self, pin: u8) -> bool {
        if !self.on {
            return false;
        }
        let nibble = pin as usize / 4;
        let bit = pin % 4;
        let segments = if nibble < GROUPS {
            self.h1[nibble]
        } else if nibble < GROUPS * 2 {
            self.h2[nibble - GROUPS]
        } else {
            return false;
        };
        segments & (1 << bit) != 0
    }
}

/// An SM5A and its program ROM.
pub struct Sm5a {
    rom: [u8; ROM_BYTES],
    ram: [u8; BANKS * ROWS],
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
    r: u8,
    r_out: u8,
    bp: u8,
    mx: u8,
    cb: u8,
    rsub: bool,
    o: [u8; GROUPS],
    ox: [u8; GROUPS],
    stack: [u16; STACK_LEVELS],
    div: u16,
    gamma: u8,
    k: u8,
    ba: bool,
    b: bool,
    ext_wakeup: bool,
    halt: bool,
    illegal: u32,
}

impl Sm5a {
    /// A powered-on SM5A running `rom`, which must be one 1,856-byte dump.
    pub fn new(rom: &[u8]) -> Result<Sm5a, String> {
        if rom.len() != ROM_BYTES {
            return Err(format!(
                "an SM5A dump is {ROM_BYTES} bytes, this one is {}",
                rom.len()
            ));
        }
        let mut core = Sm5a {
            rom: [0; ROM_BYTES],
            ram: [0; BANKS * ROWS],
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
            r: 0,
            r_out: 0,
            bp: 0,
            mx: 0,
            cb: 0,
            rsub: false,
            o: [0; GROUPS],
            ox: [0; GROUPS],
            stack: [0; STACK_LEVELS],
            div: 0,
            gamma: 0,
            k: 0,
            ba: false,
            b: false,
            ext_wakeup: false,
            halt: false,
            illegal: 0,
        };
        core.rom.copy_from_slice(rom);
        core.reset();
        Ok(core)
    }

    /// The ACL pin (`03-game-and-watch.md` §4): the reset button, not a pad key. The program
    /// counter starts at 0x3c0 and the display latches keep whatever they held, as on the part.
    pub fn reset(&mut self) {
        self.skip = false;
        self.halt = false;
        self.bmask = 0;
        self.op = 0;
        self.prev_op = 0;
        self.reset_vector();
        self.prev_pc = self.pc;
        self.bp = 1;
        self.r_out = 0;
        self.r = 0xf;
        // The SM500's reset: one stack level already pushed, divider low six bits cleared, the 1S
        // flag set so the first TIS has something to test.
        self.push_stack();
        self.div &= 0x3f;
        self.gamma = 1;
        self.cb = 0;
        self.rsub = false;
    }

    /// Runs until at least `cycles` machine cycles are spent and returns how many it spent: the
    /// last instruction is never cut in half, so it can run one cycle past the budget.
    pub fn run_cycles(&mut self, cycles: u32) -> u32 {
        let mut spent = 0;
        while spent < cycles {
            if self.halt {
                // Halted, the crystal still runs: the divider keeps counting, and the 1 Hz 1S edge
                // or a key press wakes the MCU (MAME's divider timer ticks through halt too).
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
        // Only the LBL immediate and the 0x5e prefix carry a second byte on this part.
        if self.op == 0x5e || self.op == 0x5f {
            cost += 1;
            self.param = self.rom_read(self.pc);
            self.increment_pc();
        }
        if self.skip {
            self.skip = false;
            self.op = 0; // a skipped opcode executes as SKIP
        } else {
            self.execute_one();
        }
        cost
    }

    /// MAME's nested switch on the same table, flattened: every one of the 256 opcodes decodes,
    /// and only an unknown 0x5e suffix is illegal.
    fn execute_one(&mut self) {
        match self.op as u8 {
            0x00 => {} // SKIP
            0x01 => self.op_atr(),
            0x02 => self.op_sbm(),
            0x03 => self.op_atbp(),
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
            0x50 => self.op_tal(),
            0x51 => self.op_tb(),
            0x52 => self.op_tc(),
            0x53 => self.op_tam(),
            0x54..=0x57 => self.op_tmi(),
            0x58 => self.op_tis(),
            0x59 => self.op_ptw(),
            0x5a => self.op_ta0(),
            0x5b => self.op_tabl(),
            0x5c => self.op_tw(),
            0x5d => self.op_dtw(),
            0x5e => {
                // The prefix and its byte form one opcode, as upstream records it.
                self.op = self.op << 8 | self.param as u16;
                match self.param {
                    0x00 => self.op_cend(),
                    0x04 => self.op_dta(),
                    _ => self.op_illegal(),
                }
            }
            0x5f => self.op_lbl(),
            0x60 => self.op_comcn(),
            0x61 => self.op_pdtw(),
            0x62 => self.op_wr(),
            0x63 => self.op_ws(),
            0x64 => self.op_incb(),
            0x65 => self.op_idiv(),
            0x66 => self.op_rc(),
            0x67 => self.op_sc(),
            0x68 => self.op_rmf(),
            0x69 => self.op_smf(),
            0x6a => self.op_kta(),
            0x6b => self.op_rbm(),
            0x6c => self.op_decb(),
            0x6d => self.op_comcb(),
            0x6e => self.op_rtn0(),
            0x6f => self.op_rtn1(),
            0x70..=0x7f => self.op_ssr(),
            0x80..=0xbf => self.op_tr(),
            0xc0..=0xff => self.op_trs(),
        }
    }

    // -- buses and time ---------------------------------------------------------------------

    /// A program byte: 0x740 bytes of ROM, and reads above it wrap to its last page.
    fn rom_read(&self, addr: u16) -> u8 {
        let addr = (addr & 0x7ff) as usize;
        if addr >= 0x700 {
            self.rom[0x700 | (addr & 0x3f)]
        } else {
            self.rom[addr]
        }
    }

    /// The RAM cell an address selects. Rows 0-c of banks 0-4 decode directly; every other address
    /// falls through to the part's mirror, which clears bits 0-1 (so rows d-f become row c) and
    /// then lands in bank 4, the last bank there is.
    fn ram_index(addr: u8) -> usize {
        let addr = addr & 0x7f;
        let (bank, row) = (addr >> 4, addr & 0xf);
        if bank <= 4 && row <= 0xc {
            bank as usize * ROWS + row as usize
        } else {
            let folded = addr & 0x7c;
            (folded >> 4).min(4) as usize * ROWS + (folded & 0xf).min(0xc) as usize
        }
    }

    /// The four bits of RAM an address selects.
    pub fn ram(&self, addr: u8) -> u8 {
        self.ram[Self::ram_index(addr)]
    }

    /// Writes four bits of RAM, for a state load or a test setup.
    pub fn write_ram(&mut self, addr: u8, value: u8) {
        self.ram[Self::ram_index(addr)] = value & 0xf;
    }

    /// A program byte as the CPU reads it, mirrors included.
    pub fn rom(&self, addr: u16) -> u8 {
        self.rom_read(addr)
    }

    fn tick(&mut self, cycles: u32) {
        // The divider counts crystal clocks, two per machine cycle, and wraps once a second.
        for _ in 0..cycles * CLOCKS_PER_CYCLE {
            self.div = (self.div + 1) & 0x7fff;
            if self.div == 0 {
                self.gamma |= 1;
            }
        }
    }

    fn interrupt(&mut self) {
        self.halt = false;
        self.wakeup_vector();
    }

    fn reset_vector(&mut self) {
        self.do_branch(0, 0xf, 0);
    }

    fn wakeup_vector(&mut self) {
        self.cb = 0;
        self.do_branch(0, 0, 0);
    }

    // -- registers --------------------------------------------------------------------------

    fn increment_pc(&mut self) {
        // PL, the low six bits, is a linear-feedback shift register: the bit shifted in at the top
        // is set when bits 0 and 1 match. The page is untouched, so the 63 live addresses of a
        // page are visited in this order, never 0x3f (the LFSR's dead state).
        const PAGE: u16 = 0x3f;
        let feed = if ((self.pc >> 1) ^ self.pc) & 1 != 0 {
            0
        } else {
            (PAGE >> 1) ^ PAGE
        };
        self.pc = feed | ((self.pc >> 1) & (PAGE >> 1)) | (self.pc & !PAGE);
    }

    fn do_branch(&mut self, pu: u8, pm: u8, pl: u8) {
        let addr = ((pu as u16) << 10) | (((pm as u16) << 6) & 0x3c0) | (pl as u16 & 0x3f);
        self.pc = addr & 0x7ff;
    }

    fn push_stack(&mut self) {
        // One return slot on this part: a second call overwrites the first, as on the chip.
        self.stack[0] = self.pc;
    }

    fn pop_stack(&mut self) {
        self.pc = self.stack[0] & 0x7ff;
    }

    fn ram_r(&self) -> u8 {
        self.ram((self.bmask | (self.bm << 4) | self.bl) & 0x7f) & 0xf
    }

    fn ram_w(&mut self, data: u8) {
        self.write_ram((self.bmask | (self.bm << 4) | self.bl) & 0x7f, data);
    }

    fn bitmask(&self) -> u8 {
        1 << (self.op as u8 & 3)
    }

    fn set_su(&mut self, su: u8) {
        self.stack[0] = (self.stack[0] & !0x3c0) | ((su as u16) << 6 & 0x3c0);
    }

    fn get_su(&self) -> u8 {
        ((self.stack[0] >> 6) & 0xf) as u8
    }

    fn digit(&self) -> u8 {
        let row = ((self.bp >> 3) & 1) as usize;
        DIGITS[row << 4 | self.acc as usize] | if row == 0 { self.mx } else { 0 }
    }

    fn shift_w(&mut self) {
        for i in 0..GROUPS - 1 {
            self.ox[i] = self.ox[i + 1];
        }
    }

    /// The R pins are active low; only R1 drives the piezo, under direct program control.
    fn clock_melody(&mut self) {
        self.r_out = !self.r & 0xf;
    }

    // -- RAM address instructions -----------------------------------------------------------

    fn op_lb(&mut self) {
        // LB x: load part of the RAM address register.
        let op = self.op as u8;
        self.bm = op & 3;
        self.bl = (op >> 2 & 3) | if op & 0xc != 0 { 8 } else { 0 };
    }

    fn op_lbl(&mut self) {
        // LBL xy: load the whole RAM address register from the immediate byte.
        self.bl = self.param & 0xf;
        self.bm = (self.param & 0x7f) >> 4;
    }

    fn op_sbm(&mut self) {
        self.bm |= 4;
    }

    fn op_rbm(&mut self) {
        self.bm &= !4;
    }

    fn op_exbla(&mut self) {
        std::mem::swap(&mut self.acc, &mut self.bl);
    }

    fn op_incb(&mut self) {
        // INCB: BL overflows on its third bit, not its fourth, and skips when it does.
        self.bl = (self.bl + 1) & 0xf;
        self.skip = self.bl == 8;
    }

    fn op_decb(&mut self) {
        self.bl = (self.bl.wrapping_sub(1)) & 0xf;
        self.skip = self.bl == 0xf;
    }

    // -- ROM address instructions -----------------------------------------------------------

    fn op_ssr(&mut self) {
        // SSR x: set the stack's page bits, which the next TR reads.
        self.set_su(self.op as u8 & 0xf);
    }

    fn op_tr(&mut self) {
        // TR x: jump within the ROM, page from the CB flag and the stack's upper bits.
        self.pc = (self.pc & !0x3f) | (self.op & 0x3f);
        if !self.rsub {
            let su = self.get_su();
            self.do_branch(self.cb, su, self.pc as u8 & 0x3f);
        }
    }

    fn op_trs(&mut self) {
        // TRS x: call, then a second byte of TRS moves the same call to another page.
        if !self.rsub {
            self.rsub = true;
            let su = self.get_su();
            self.push_stack();
            self.do_branch(1, 0, self.op as u8 & 0x3f);
            if (self.prev_op & 0xf0) == 0x70 {
                self.do_branch(self.cb, su, self.pc as u8 & 0x3f);
            }
        } else {
            self.pc = (self.pc & !0xff) | ((self.op << 2) & 0xc0) | (self.op & 0xf);
        }
    }

    fn op_rtn0(&mut self) {
        self.pop_stack();
        self.rsub = false;
    }

    fn op_rtn1(&mut self) {
        self.op_rtn0();
        self.skip = true;
    }

    fn op_comcb(&mut self) {
        self.cb ^= 1;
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

    // -- LCD latch --------------------------------------------------------------------------

    fn op_ptw(&mut self) {
        // PTW: copy the last two W' groups into W.
        self.o[GROUPS - 1] = self.ox[GROUPS - 1];
        self.o[GROUPS - 2] = self.ox[GROUPS - 2];
    }

    fn op_tw(&mut self) {
        self.o = self.ox;
    }

    fn op_pdtw(&mut self) {
        // PDTW: shift a digit into the last two W' groups.
        self.ox[GROUPS - 2] = self.ox[GROUPS - 1];
        self.ox[GROUPS - 1] = self.digit();
    }

    fn op_dtw(&mut self) {
        self.shift_w();
        self.ox[GROUPS - 1] = self.digit();
    }

    fn op_wr(&mut self) {
        self.shift_w();
        self.ox[GROUPS - 1] = self.acc & 7;
    }

    fn op_ws(&mut self) {
        self.shift_w();
        self.ox[GROUPS - 1] = self.acc | 8;
    }

    fn op_atbp(&mut self) {
        self.bp = self.acc;
    }

    fn op_comcn(&mut self) {
        self.bp ^= 8;
    }

    fn op_rmf(&mut self) {
        self.mx = 0;
        self.acc = 0;
    }

    fn op_smf(&mut self) {
        self.mx = 1;
    }

    // -- I/O --------------------------------------------------------------------------------

    fn op_kta(&mut self) {
        self.acc = self.k & 0xf;
    }

    fn op_tal(&mut self) {
        self.skip = self.ba;
    }

    fn op_tb(&mut self) {
        self.skip = self.b;
    }

    fn op_atr(&mut self) {
        self.r = self.acc;
        self.clock_melody();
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
        // ADX x: add an immediate; x = 10 never skips, even when it carries (the timer read).
        let x = self.op as u8 & 0xf;
        self.acc += x;
        self.skip = x != 10 && (self.acc & 0x10) != 0;
        self.acc &= 0xf;
    }

    fn op_coma(&mut self) {
        self.acc ^= 0xf;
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

    fn op_rm(&mut self) {
        let bit = self.bitmask();
        self.ram_w(self.ram_r() & !bit);
    }

    fn op_sm(&mut self) {
        let bit = self.bitmask();
        self.ram_w(self.ram_r() | bit);
    }

    // -- time ------------------------------------------------------------------------------

    fn op_idiv(&mut self) {
        self.div &= 0x3f;
    }

    fn op_dta(&mut self) {
        self.acc = ((self.div >> 11) & 0xf) as u8;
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

    /// True after CEND, until a key press or the 1 Hz edge wakes the MCU.
    pub fn halted(&self) -> bool {
        self.halt
    }

    /// The divider's low fifteen bits.
    pub fn divider(&self) -> u16 {
        self.div
    }

    /// The R pins, active low, as the part drives them.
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

    /// The LCD latch as it stands, which is the picture.
    pub fn latch(&self) -> Latch {
        Latch {
            h1: self.o,
            h2: self.ox,
            on: self.bp & 1 != 0,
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

    /// The core's own bytes in a save state: the shared register block, the sixty-five RAM
    /// nibbles packed two a byte, then the latch's eighteen nibbles and the display flag
    /// (`03-game-and-watch.md` §8; the block's table is in `state`).
    ///
    /// The ROM and the illegal-opcode count are not part of it: the machine holds the dump, and a
    /// count of past refusals cannot change the next opcode.
    pub const STATE_BYTES: usize =
        state::REGISTER_BYTES + state::packed(BANKS * ROWS) + LATCH_BYTES;

    /// Writes the core's state, [`Sm5a::STATE_BYTES`] long.
    pub fn save_state(&self) -> Vec<u8> {
        let mut out = vec![0u8; Self::STATE_BYTES];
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
        reg[17] = self.mx;
        reg[18] = self.cb;
        reg[19] = u8::from(self.rsub);
        reg[20..22].copy_from_slice(&self.stack[0].to_le_bytes());
        reg[24..26].copy_from_slice(&self.div.to_le_bytes());
        reg[26] = self.gamma;
        reg[27] = self.k;
        reg[28] = u8::from(self.ba)
            | u8::from(self.b) << 1
            | u8::from(self.ext_wakeup) << 2
            | u8::from(self.halt) << 3;

        let ram =
            &mut out[state::REGISTER_BYTES..state::REGISTER_BYTES + state::packed(BANKS * ROWS)];
        state::pack(&self.ram, ram);

        let latch = &mut out[state::REGISTER_BYTES + state::packed(BANKS * ROWS)..];
        let mut cells = [0u8; GROUPS * 2];
        cells[..GROUPS].copy_from_slice(&self.o);
        cells[GROUPS..].copy_from_slice(&self.ox);
        state::pack(&cells, &mut latch[..9]);
        latch[9] = u8::from(self.bp & 1 != 0);
        out
    }

    /// Restores what [`Sm5a::save_state`] wrote, or says why the bytes are not that.
    ///
    /// Every field is masked to the width the part has, so a blob written by another tool cannot
    /// index a table out of its bounds. The ROM, the display's `on` flag's source (`bp`) and the
    /// illegal-opcode count are the machine's or a diagnostic, not the state.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != Self::STATE_BYTES {
            return Err(format!(
                "an SM5A state is {} bytes, this one is {}",
                Self::STATE_BYTES,
                bytes.len()
            ));
        }
        let reg = &bytes[..state::REGISTER_BYTES];
        self.pc = u16::from_le_bytes([reg[0], reg[1]]) & 0x7ff;
        self.prev_pc = u16::from_le_bytes([reg[2], reg[3]]) & 0x7ff;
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
        self.mx = reg[17] & 1;
        self.cb = reg[18] & 1;
        self.rsub = reg[19] & 1 != 0;
        self.stack[0] = u16::from_le_bytes([reg[20], reg[21]]) & 0x7ff;
        self.div = u16::from_le_bytes([reg[24], reg[25]]) & 0x7fff;
        self.gamma = reg[26] & 1;
        self.k = reg[27] & 0xf;
        self.ba = reg[28] & 1 != 0;
        self.b = reg[28] & 2 != 0;
        self.ext_wakeup = reg[28] & 4 != 0;
        self.halt = reg[28] & 8 != 0;

        let at = state::REGISTER_BYTES;
        state::unpack(&bytes[at..at + state::packed(BANKS * ROWS)], &mut self.ram);

        let latch = &bytes[at + state::packed(BANKS * ROWS)..];
        let mut cells = [0u8; GROUPS * 2];
        state::unpack(&latch[..9], &mut cells);
        self.o.copy_from_slice(&cells[..GROUPS]);
        self.ox.copy_from_slice(&cells[GROUPS..]);
        self.bp = self.bp & !1 | u8::from(latch[9] & 1 != 0);
        Ok(())
    }
}
