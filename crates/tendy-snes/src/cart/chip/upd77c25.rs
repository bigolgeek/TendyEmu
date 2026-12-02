//! The NEC uPD77C25, the processor inside every DSP-n cartridge (fullsnes "DSP-n Chips"), and its
//! wider sibling, the uPD96050 inside the ST010/ST011 (fullsnes "Seta ST010/ST011 Chips": "a
//! slightly extended NEC uPD77C25 with more ROM and RAM, faster CPU clock").
//!
//! A table decode of fullsnes "uPD77C25 Opocode Encoding": every opcode is 24 bits and executes
//! in one clock. Bit 23 = 0 is ALU (RT, P, ALU opcode, A, DPL, DPH, RP, SRC, DST); bits 23-22 =
//! `10` is JP (BRCH, NA); `11` is LD (16-bit ID, DST). Registers and flags are fullsnes
//! "Registers" and "FlagA/FlagB".
//!
//! One interpreter serves both parts: fullsnes "Registers" gives the widths ("DP ... (ST010/11:
//! 11-bit)", "RP ... (ST010/11: 11-bit)", "PC ... (ST010/11: 14-bit)", "STACK ... 11-bit x
//! 4-levels (ST010/11: 14-bit x 8-level)"), and [`Widths`] carries them. The chip picks its
//! variant; a title never does. The data RAM is not a field: `DP` addresses the caller's
//! [`DataRam`], which is the uPD77C25's own 256-word array on a DSP board and the cartridge's
//! 4096-byte RAM (2048 words) on an ST010 board — one block with two views (spec 06 §3.2).
//!
//! `UNVERIFIED:` the order of effects inside one ALU word (read SRC, form P, ALU, write DST, then
//! adjust DP/RP), the exact carry/overflow sense of each opcode's flag columns, P = K*L*2 truncated
//! to 16 bits, stack over/underflow and the SGN source are not stated by fullsnes; each is a
//! choice recorded here, and the chip's own firmware is the test (spec 01 §2.4).
//!
//! The serial ports SI/SO are not wired to anything on a DSP cartridge as far as fullsnes says,
//! so their sources read zero and their destinations are accepted and dropped. fullsnes
//! "Interrupts (Vector 100h)" describes the chip's INT pin; no source names a cartridge net that
//! raises it, so no interrupt is modelled.
//!
//! The three ST010-only JP entries (fullsnes "JP Instructions (Jump/Call)": "(*) Opcodes 000h,
//! 101h, 141h supported on ST010/ST011 only. On that CPU, PC.bit13 can be manipulated by
//! unconditional jump/call/ret (whilst conditional jumps affect only PC.bit12-0)") are decoded
//! only by the wide variant. `JMPSO` jumps to the address held in the serial output register,
//! which is not modelled, so it moves no program counter here (`UNVERIFIED:`, spec 06 §2.3).

use super::firmware::Firmware;

/// `S0`, the sign flag: the result's bit 15.
const F_S0: u8 = 0x01;
/// `Z`, the zero flag: the result is 0000h.
const F_Z: u8 = 0x02;
/// `C`, the carry/borrow flag.
const F_C: u8 = 0x04;
/// `OV0`, overflow in this operation.
const F_OV0: u8 = 0x08;
/// `S1`, the direction of the last overflow.
const F_S1: u8 = 0x10;
/// `OV1`, toggled by every overflow.
const F_OV1: u8 = 0x20;

/// The 16-bit words a program addresses with `DP`.
///
/// On a DSP-n board this is the chip's own 256-word data RAM; on an ST010 board it is the
/// cartridge's battery-backed RAM, which is also the `.srm` (spec 06 §2.7), so the two views are
/// one block. `DP` is always masked to its width before an index reaches this trait.
pub trait DataRam {
    fn read(&self, index: usize) -> u16;
    fn write(&mut self, index: usize, value: u16);
}

/// The uPD77C25's own data RAM: an array, as #37's chip stores it.
impl<const N: usize> DataRam for [u16; N] {
    fn read(&self, index: usize) -> u16 {
        self[index]
    }

    fn write(&mut self, index: usize, value: u16) {
        self[index] = value;
    }
}

/// The register widths that differ between the two parts (fullsnes "Registers").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widths {
    /// `PC`, in bits: 11 on the uPD77C25, 14 on the uPD96050.
    pub pc: u8,
    /// Stack entries: 4 on the uPD77C25, 8 on the uPD96050. Each entry is `pc` bits wide.
    pub stack: u8,
    /// `DP`, in bits: 8 or 11.
    pub dp: u8,
    /// `RP`, in bits: 10 or 11.
    pub rp: u8,
    /// `NA`, in bits: 11 or 13.
    pub na: u8,
}

impl Widths {
    /// fullsnes "Registers" for the part #37's DSP-n cartridges hold.
    pub const UPD77C25: Widths = Widths {
        pc: 11,
        stack: 4,
        dp: 8,
        rp: 10,
        na: 11,
    };

    /// The same table's "(ST010/11: ...)" columns, plus the two extra NA bits that the JP word's
    /// bits 1-0 carry on that part ("1-0 - Reserved (should be zero) (ST010/ST011: Bit12-11 of
    /// NA)") and the three ST010-only JP entries.
    pub const UPD96050: Widths = Widths {
        pc: 14,
        stack: 8,
        dp: 11,
        rp: 11,
        na: 13,
    };

    /// The mask of the low `bits` bits.
    const fn mask(bits: u8) -> u16 {
        (1u16 << bits) - 1
    }

    fn pc_mask(self) -> u16 {
        Self::mask(self.pc)
    }

    fn dp_mask(self) -> u16 {
        Self::mask(self.dp)
    }

    fn rp_mask(self) -> u16 {
        Self::mask(self.rp)
    }

    fn na_mask(self) -> u16 {
        Self::mask(self.na)
    }

    fn stack_mask(self) -> u8 {
        self.stack - 1
    }

    /// True for the wider part: only it decodes JP entries 000h, 101h and 141h.
    fn wide(self) -> bool {
        self.na > 11
    }
}

/// The uPD77C25 / uPD96050 processor.
///
/// K/L/AccA/AccB/TR/TRB/SR/DR are 16 bits on both parts; `PC`, the stack, `DP`, `RP` and `NA`
/// take [`Widths`]. The data RAM is the caller's (see [`DataRam`]).
#[derive(Clone, Debug)]
pub struct Upd77c25 {
    pub pc: u16,
    pub stack: [u16; 8],
    pub sp: u8,
    pub dp: u16,
    pub rp: u16,
    pub k: u16,
    pub l: u16,
    pub acc_a: u16,
    pub acc_b: u16,
    pub flag_a: u8,
    pub flag_b: u8,
    pub tr: u16,
    pub trb: u16,
    pub sr: u16,
    pub dr: u16,
    /// Which 8-bit fragment of `dr` the S-CPU moves next: 0 low, 1 high (16-bit DR mode only).
    pub dr_byte: u8,
    /// Request for Master, output as SR bit 15.
    pub rqm: bool,
    /// DR Status, output as SR bit 12: busy between the two fragments of a 16-bit transfer.
    pub drs: bool,
    pub si_ack: bool,
    pub so_ack: bool,
    /// The part this instance is: `UPD77C25` or `UPD96050`.
    pub widths: Widths,
    /// The program ROM, as loaded.
    pub prog: Vec<u32>,
    /// The data ROM (`RP`-addressed), as loaded.
    pub data: Vec<u16>,
    /// K * L * 2, recomputed after every instruction that writes K or L (fullsnes "Multiplier").
    pub product: i32,
    /// CRC32 of the image these `prog`/`data` came from; the state compares it.
    pub firmware_crc: u32,
}

impl Upd77c25 {
    /// A uPD77C25 (the DSP-n part) holding `firmware`, in its power-on register state.
    pub fn new(firmware: &Firmware) -> Upd77c25 {
        Upd77c25::with_widths(firmware, Widths::UPD77C25)
    }

    /// The same chip with `widths`: the ST010's uPD96050 is this call with [`Widths::UPD96050`].
    pub fn with_widths(firmware: &Firmware, widths: Widths) -> Upd77c25 {
        let mut cpu = Upd77c25 {
            pc: 0,
            stack: [0; 8],
            sp: 0,
            dp: 0,
            rp: 0,
            k: 0,
            l: 0,
            acc_a: 0,
            acc_b: 0,
            flag_a: 0,
            flag_b: 0,
            tr: 0,
            trb: 0,
            sr: 0,
            dr: 0,
            dr_byte: 0,
            rqm: false,
            drs: false,
            si_ack: false,
            so_ack: false,
            widths,
            prog: firmware.prog.clone(),
            data: firmware.data.clone(),
            product: 0,
            firmware_crc: firmware.crc32,
        };
        cpu.reset();
        cpu
    }

    /// fullsnes "Reset": "PC=000h, FlagA=00h, FlagB=00h, SR=0000h, DRQ=0, SORQ=0, SI.ACK=0,
    /// SO.ACK=0, and RP=3FFh. Other registers and Data RAM are left unchanged."
    ///
    /// `UNVERIFIED:` the reset value of `RP` on the wider 11-bit register: fullsnes gives `3FFh`,
    /// a 10-bit value, and no source gives a wider one, so both parts take `3FFh` (spec 06 §2.3).
    pub fn reset(&mut self) {
        self.pc = 0;
        self.flag_a = 0;
        self.flag_b = 0;
        self.sr = 0;
        self.rqm = false;
        self.drs = false;
        self.si_ack = false;
        self.so_ack = false;
        self.rp = 0x03FF;
    }

    /// Executes one instruction against `ram`.
    ///
    /// `UNVERIFIED:` an opcode whose bit 23 is set and bit 22 clear (the JP form) with a BRCH value
    /// fullsnes's table does not list (odd values outside the conditional rows) does nothing to PC
    /// and falls through; the firmware is not expected to contain one.
    pub fn step(&mut self, ram: &mut impl DataRam) {
        let word = self.prog[(self.pc & self.widths.pc_mask()) as usize] & 0x00FF_FFFF;
        self.pc = (self.pc + 1) & self.widths.pc_mask();
        if word & 0x0080_0000 == 0 {
            self.alu(word, ram);
        } else if word & 0x0040_0000 == 0 {
            self.jump(word);
        } else {
            self.load(word, ram);
        }
    }

    /// The accumulator the `A` bit selects, and its flags.
    fn acc(&self, a: bool) -> (u16, u8) {
        if a {
            (self.acc_b, self.flag_b)
        } else {
            (self.acc_a, self.flag_a)
        }
    }

    fn set_acc(&mut self, a: bool, value: u16, flags: u8) {
        if a {
            self.acc_b = value;
            self.flag_b = flags;
        } else {
            self.acc_a = value;
            self.flag_a = flags;
        }
    }

    /// One ALU word, in the order the spec records as unverified: SRC, P, the operation, DST,
    /// then the pointer adjustments.
    fn alu(&mut self, word: u32, ram: &mut impl DataRam) {
        let rt = word & 0x0040_0000 != 0;
        let p_select = (word >> 20) & 3;
        let op = ((word >> 16) & 0xF) as u8;
        let a_select = word & 0x0000_8000 != 0;
        let dpl = ((word >> 13) & 3) as u8;
        let dph = ((word >> 9) & 0xF) as u16;
        let rp_dec = word & 0x0000_0100 != 0;
        let src = ((word >> 4) & 0xF) as u8;
        let dst = (word & 0xF) as u8;

        let (acc, flags) = self.acc(a_select);
        let source = self.read_src(src, ram);
        let p = match p_select {
            0 => ram.read(self.dp as usize),
            1 => source,
            2 => (self.product >> 16) as u16,
            _ => self.product as u16,
        };
        let other_carry = if a_select {
            self.flag_a & F_C != 0
        } else {
            self.flag_b & F_C != 0
        };

        let (result, new_flags) = alu_op(op, acc, p, other_carry, flags);
        self.set_acc(a_select, result, new_flags);

        self.write_dst(dst, source, ram);

        // DP.3-0: 0=DPNOP, 1=DPINC, 2=DPDEC, 3=DPCLR; the DPH field is XORed into DP's high
        // nibble. (`UNVERIFIED:` both apply after the instruction, so `DST=@MEM` wrote the old DP;
        // how a 4-bit DPH adjusts an 11-bit DP is spec 06 §2.3's other open question, so the field
        // sits at the top of the register on both widths.)
        let mask = self.widths.dp_mask();
        let low = self.dp & 0x0F;
        self.dp = match dpl {
            1 => (self.dp & !0x0F) | ((low + 1) & 0x0F),
            2 => (self.dp & !0x0F) | ((low.wrapping_sub(1)) & 0x0F),
            3 => self.dp & !0x0F,
            _ => self.dp,
        };
        self.dp = (self.dp ^ (dph << (self.widths.dp - 4))) & mask;
        if rp_dec {
            self.rp = self.rp.wrapping_sub(1) & self.widths.rp_mask();
        }

        if rt {
            self.ret();
        }
    }

    /// The SRC field (bits 7-4). `DR`/`DRNF` are the parallel port; a read of `DR` asks the S-CPU
    /// for a word (RQM), `DRNF` ("DR without RQM/DRQ") does not.
    fn read_src(&mut self, src: u8, ram: &mut impl DataRam) -> u16 {
        match src {
            0x00 => self.trb,
            0x01 => self.acc_a,
            0x02 => self.acc_b,
            0x03 => self.tr,
            0x04 => self.dp,
            0x05 => self.rp,
            0x06 => self.data[(self.rp & self.widths.rp_mask()) as usize],
            0x07 => 0x8000u16.wrapping_sub(u16::from(self.flag_a & F_S1 != 0)),
            0x08 => {
                self.rqm = true;
                self.dr
            }
            0x09 => self.dr,
            0x0A => self.sr_view(),
            // SIM/SIL: the serial input, LSB/MSB first. No DSP board wires SI to anything
            // fullsnes describes, so it reads zero.
            0x0B | 0x0C => 0,
            0x0D => self.k,
            0x0E => self.l,
            _ => ram.read(self.dp as usize),
        }
    }

    /// The DST field (bits 3-0). `@KLR` and `@KLM` are the two multiply-input combinations; both
    /// change K or L and so recompute the product.
    fn write_dst(&mut self, dst: u8, value: u16, ram: &mut impl DataRam) {
        let mask = self.widths.dp_mask();
        match dst {
            0x00 => {}
            0x01 => self.acc_a = value,
            0x02 => self.acc_b = value,
            0x03 => self.tr = value,
            0x04 => self.dp = value & mask,
            0x05 => self.rp = value & self.widths.rp_mask(),
            0x06 => {
                self.dr = value;
                self.rqm = true;
                self.dr_byte = 0;
                self.drs = false;
            }
            0x07 => self.sr = value & 0x6F83,
            0x08 | 0x09 => {}
            0x0A => {
                self.k = value;
                self.recompute_product();
            }
            0x0B => {
                self.k = value;
                self.l = self.data[(self.rp & self.widths.rp_mask()) as usize];
                self.recompute_product();
            }
            0x0C => {
                self.l = value;
                self.k = ram.read(((self.dp | 0x40) & mask) as usize);
                self.recompute_product();
            }
            0x0D => {
                self.l = value;
                self.recompute_product();
            }
            0x0E => self.trb = value,
            _ => ram.write(self.dp as usize, value),
        }
    }

    fn recompute_product(&mut self) {
        let k = i32::from(self.k as i16);
        let l = i32::from(self.l as i16);
        self.product = k.wrapping_mul(l).wrapping_mul(2);
    }

    /// One LD word: a 16-bit immediate into the DST field, no ALU and no pointer step.
    fn load(&mut self, word: u32, ram: &mut impl DataRam) {
        let id = ((word >> 6) & 0xFFFF) as u16;
        let dst = (word & 0xF) as u8;
        self.write_dst(dst, id, ram);
    }

    /// The JP word's NA field: bits 12-2, plus bits 1-0 as NA12-11 on the wider part (fullsnes
    /// "JP Instructions (Jump/Call)": "1-0 - Reserved (should be zero) (ST010/ST011: Bit12-11 of
    /// NA)"). Which of the two carries NA12 and which NA11 is `UNVERIFIED:` (spec 06 §2.3); the
    /// firmware's own targets are all inside 11 bits.
    fn next_address(&self, word: u32) -> u16 {
        let low = ((word >> 2) & 0x07FF) as u16;
        if self.widths.wide() {
            low | (((word & 3) as u16) << 11)
        } else {
            low
        }
    }

    /// One JP word. BRCH (bits 21-13) selects the operation, NA (bits 12-2) the destination.
    fn jump(&mut self, word: u32) {
        let brch = ((word >> 13) & 0x01FF) as u16;
        let na = self.next_address(word) & self.widths.na_mask();
        // A conditional jump leaves every PC bit above NA alone: on the wider part that is
        // PC.bit13 (fullsnes "JP Instructions (Jump/Call)").
        let low_target = (self.pc & !self.widths.na_mask()) | na;
        let taken = match brch {
            // JMPSO jumps to the address in the serial output register; the port is not wired,
            // so it lands where it was.
            0x000 => false,
            0x100 => {
                self.pc = low_target;
                false
            }
            // The three entries fullsnes marks "(*) supported on ST010/ST011 only"; 101h and 141h
            // target 2000h..3FFFh, i.e. PC.bit13 set.
            0x101 if self.widths.wide() => {
                self.pc = 0x2000 | na;
                false
            }
            // The four unconditional entries in fullsnes's table: JMP x2 and CALL x2.
            0x140 => {
                self.call(low_target);
                false
            }
            0x141 if self.widths.wide() => {
                self.call(0x2000 | na);
                false
            }
            0x101 | 0x141 => false,
            0x080 => !self.ca(false),
            0x082 => self.ca(false),
            0x084 => !self.ca(true),
            0x086 => self.ca(true),
            0x088 => !self.zero(false),
            0x08A => self.zero(false),
            0x08C => !self.zero(true),
            0x08E => self.zero(true),
            0x090 => !self.ov0(false),
            0x092 => self.ov0(false),
            0x094 => !self.ov0(true),
            0x096 => self.ov0(true),
            0x098 => !self.ov1(false),
            0x09A => self.ov1(false),
            0x09C => !self.ov1(true),
            0x09E => self.ov1(true),
            0x0A0 => !self.s0(false),
            0x0A2 => self.s0(false),
            0x0A4 => !self.s0(true),
            0x0A6 => self.s0(true),
            0x0A8 => !self.s1(false),
            0x0AA => self.s1(false),
            0x0AC => !self.s1(true),
            0x0AE => self.s1(true),
            0x0B0 => self.dp & 0x0F == 0,
            0x0B1 => self.dp & 0x0F != 0,
            0x0B2 => self.dp & 0x0F == 0x0F,
            0x0B3 => self.dp & 0x0F != 0x0F,
            0x0B4 => !self.si_ack,
            0x0B6 => self.si_ack,
            0x0B8 => !self.so_ack,
            0x0BA => self.so_ack,
            0x0BC => !self.rqm,
            0x0BE => self.rqm,
            _ => false,
        };
        if taken {
            self.pc = low_target;
        }
    }

    fn ca(&self, a: bool) -> bool {
        let (_, flags) = self.acc(a);
        flags & F_C != 0
    }

    fn zero(&self, a: bool) -> bool {
        let (_, flags) = self.acc(a);
        flags & F_Z != 0
    }

    fn ov0(&self, a: bool) -> bool {
        let (_, flags) = self.acc(a);
        flags & F_OV0 != 0
    }

    fn ov1(&self, a: bool) -> bool {
        let (_, flags) = self.acc(a);
        flags & F_OV1 != 0
    }

    fn s0(&self, a: bool) -> bool {
        let (_, flags) = self.acc(a);
        flags & F_S0 != 0
    }

    fn s1(&self, a: bool) -> bool {
        let (_, flags) = self.acc(a);
        flags & F_S1 != 0
    }

    fn call(&mut self, target: u16) {
        self.stack[(self.sp & self.widths.stack_mask()) as usize] = self.pc;
        self.sp = (self.sp + 1) & self.widths.stack_mask();
        self.pc = target;
    }

    fn ret(&mut self) {
        self.sp = self.sp.wrapping_sub(1) & self.widths.stack_mask();
        self.pc = self.stack[self.sp as usize] & self.widths.pc_mask();
    }

    /// SR as the chip and the S-CPU see it: the writable bits plus the two read-only outputs,
    /// RQM (bit 15) and DRS (bit 12).
    fn sr_view(&self) -> u16 {
        let mut value = self.sr & 0x6F83;
        if self.rqm {
            value |= 0x8000;
        }
        if self.drs {
            value |= 0x1000;
        }
        value
    }

    /// The byte an S-CPU read of the SR address returns: "SR.Bit15-8 are output to D7-0 pins"
    /// (fullsnes "Status Register (SR)").
    pub fn read_sr(&self) -> u8 {
        (self.sr_view() >> 8) as u8
    }

    /// True in 8-bit DR mode: SR bit 10 (DRC), "parallel data length (0=16bit, 1=8bit)".
    fn eight_bit_dr(&self) -> bool {
        self.sr & 0x0400 != 0
    }

    /// One S-CPU read of the DR port.
    ///
    /// fullsnes "RQM": RQM "gets cleared when the remote CPU does complete reading/writing DR
    /// (complete: when DRC=8bit, or when DRC=16bit and DRS=Ready)", and DRS "gets toggled in 16bit
    /// mode after each 8bit fragment ... (the fragments are transferred LSB first, then MSB)".
    pub fn host_read_dr(&mut self) -> u8 {
        if self.eight_bit_dr() {
            self.rqm = false;
            return self.dr as u8;
        }
        let byte = if self.dr_byte == 0 {
            self.dr as u8
        } else {
            (self.dr >> 8) as u8
        };
        if self.dr_byte == 0 {
            self.dr_byte = 1;
            self.drs = true;
        } else {
            self.dr_byte = 0;
            self.drs = false;
            self.rqm = false;
        }
        byte
    }

    /// One S-CPU write of the DR port, the same LSB-first sequencing as a read.
    pub fn host_write_dr(&mut self, value: u8) {
        if self.eight_bit_dr() {
            self.dr = (self.dr & 0xFF00) | u16::from(value);
            self.rqm = false;
            return;
        }
        if self.dr_byte == 0 {
            self.dr = (self.dr & 0xFF00) | u16::from(value);
            self.dr_byte = 1;
            self.drs = true;
        } else {
            self.dr = (self.dr & 0x00FF) | (u16::from(value) << 8);
            self.dr_byte = 0;
            self.drs = false;
            self.rqm = false;
        }
    }

    /// The DR byte a side-effect-free read would see: no DRS toggle, no RQM clear.
    pub fn peek_dr(&self) -> u8 {
        if self.eight_bit_dr() || self.dr_byte == 0 {
            self.dr as u8
        } else {
            (self.dr >> 8) as u8
        }
    }

    /// Writes the register rows. The data RAM, the firmware CRC and the clock belong to the chip
    /// that owns them.
    pub fn save_registers(&self, w: &mut crate::state::StateWriter) {
        w.u16(self.pc);
        w.u8(self.sp);
        for word in self.stack {
            w.u16(word);
        }
        w.u16(self.dp);
        w.u16(self.rp);
        w.u16(self.k);
        w.u16(self.l);
        w.u16(self.acc_a);
        w.u16(self.acc_b);
        w.u8(self.flag_a);
        w.u8(self.flag_b);
        w.u16(self.tr);
        w.u16(self.trb);
        w.u16(self.sr);
        w.u16(self.dr);
        w.u8(self.dr_byte);
        w.bool(self.rqm);
        w.bool(self.drs);
        w.bool(self.si_ack);
        w.bool(self.so_ack);
    }

    /// Reads the register rows back, with the same widths.
    pub fn load_registers(
        &mut self,
        r: &mut crate::state::StateReader<'_>,
    ) -> Result<(), crate::state::StateError> {
        self.pc = r.u16()? & self.widths.pc_mask();
        self.sp = r.u8()? & self.widths.stack_mask();
        for word in &mut self.stack {
            *word = r.u16()? & self.widths.pc_mask();
        }
        self.dp = r.u16()? & self.widths.dp_mask();
        self.rp = r.u16()? & self.widths.rp_mask();
        self.k = r.u16()?;
        self.l = r.u16()?;
        self.acc_a = r.u16()?;
        self.acc_b = r.u16()?;
        self.flag_a = r.u8()? & 0x3F;
        self.flag_b = r.u8()? & 0x3F;
        self.tr = r.u16()?;
        self.trb = r.u16()?;
        self.sr = r.u16()? & 0x6F83;
        self.dr = r.u16()?;
        self.dr_byte = r.u8()? & 1;
        self.rqm = r.bool()?;
        self.drs = r.bool()?;
        self.si_ack = r.bool()?;
        self.so_ack = r.bool()?;
        self.recompute_product();
        Ok(())
    }
}

/// `S1` and `OV1` after an arithmetic operation.
///
/// fullsnes "ALU Opcode": "ADD/ADC/SUB/SBB/INC/DEC set \"S1=sf\" and \"OV1=OV1 XOR 1\" upon
/// overflow (and leave S1 and OV1 both unchanged if no overflow)." `OV0` is this operation's
/// overflow; OV1 is described as the history of the last three (`JNOVA1`: "overflow flag for last 3
/// operations"), and a toggle is what the same table specifies per operation.
fn overflow_flags(result: u16, overflow: bool, previous: u8) -> u8 {
    if overflow {
        let sign = if result & 0x8000 != 0 { F_S1 } else { 0 };
        F_OV0 | sign | ((previous ^ F_OV1) & F_OV1)
    } else {
        previous & (F_S1 | F_OV1)
    }
}

/// One ALU opcode: the result, and the accumulator's new flag byte.
///
/// `UNVERIFIED:` fullsnes's flag table names S1/S0/C/Z/OV1/OV0 per operation but does not spell out
/// the carry sense of SBB or the source bit of SAR1/RCL1; this follows the names: `C` is the carry
/// out of ADD/ADC/INC, the borrow out of SUB/SBB/DEC, and the bit shifted out of SAR1/RCL1.
fn alu_op(op: u8, acc: u16, p: u16, other_carry: bool, flags: u8) -> (u16, u8) {
    let sign = |result: u16| {
        if result & 0x8000 != 0 { F_S0 } else { 0 }
    };
    let zero = |result: u16| if result == 0 { F_Z } else { 0 };
    let logical = |result: u16| sign(result) | zero(result) | (sign(result) << 4);

    match op {
        0x0 => (acc, flags),
        0x1 => {
            let result = acc | p;
            (result, logical(result))
        }
        0x2 => {
            let result = acc & p;
            (result, logical(result))
        }
        0x3 => {
            let result = acc ^ p;
            (result, logical(result))
        }
        // SUB: `Acc = Acc-P`, SBB: `Acc = Acc-P-CY` (the other accumulator's carry).
        0x4 | 0x6 => {
            let carry = u32::from(other_carry) + u32::from(p);
            let result = acc.wrapping_sub(p).wrapping_sub(u16::from(other_carry));
            let overflow = (acc ^ p) & (acc ^ result) & 0x8000 != 0;
            let mut new = sign(result) | zero(result) | overflow_flags(result, overflow, flags);
            if u32::from(acc) < carry {
                new |= F_C;
            }
            (result, new)
        }
        // ADD: `Acc = Acc+P`, ADC: `Acc = Acc+P-CY`.
        0x5 | 0x7 => {
            let sum = u32::from(acc) + u32::from(p) + u32::from(other_carry);
            let result = sum as u16;
            let overflow = (acc ^ result) & (p ^ result) & 0x8000 != 0;
            let mut new = sign(result) | zero(result) | overflow_flags(result, overflow, flags);
            if sum > 0xFFFF {
                new |= F_C;
            }
            (result, new)
        }
        0x8 | 0x9 => {
            let (result, overflow) = if op == 0x8 {
                let result = acc.wrapping_sub(1);
                (result, acc == 0x8000)
            } else {
                let result = acc.wrapping_add(1);
                (result, acc == 0x7FFF)
            };
            let carry = match op {
                0x8 => acc == 0,
                _ => acc == 0xFFFF,
            };
            let mut new = sign(result) | zero(result) | overflow_flags(result, overflow, flags);
            if carry {
                new |= F_C;
            }
            (result, new)
        }
        0xA => {
            let result = !acc;
            (result, logical(result))
        }
        // SAR1: `Acc = Acc/2 signed`; the bit shifted out is bit 0.
        0xB => {
            let result = ((acc as i16) >> 1) as u16;
            let mut new = sign(result) | zero(result) | (sign(result) << 4);
            if acc & 1 != 0 {
                new |= F_C;
            }
            (result, new)
        }
        // RCL1: `Acc = Acc*2 + CY`; the bit shifted out is bit 15.
        0xC => {
            let result = (acc << 1) | u16::from(other_carry);
            let mut new = sign(result) | zero(result) | (sign(result) << 4);
            if acc & 0x8000 != 0 {
                new |= F_C;
            }
            (result, new)
        }
        // SLL2: `Acc = Acc*4 + 3`.
        0xD => {
            let result = (acc << 2) | 3;
            (result, logical(result))
        }
        // SLL4: `Acc = Acc*16 + 15`.
        0xE => {
            let result = (acc << 4) | 0x0F;
            (result, logical(result))
        }
        // XCHG: `Acc = Acc ROL 8`.
        _ => {
            let result = acc.rotate_left(8);
            (result, logical(result))
        }
    }
}
