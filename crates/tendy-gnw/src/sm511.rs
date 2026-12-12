// Ported from MAME (BSD-3-Clause), commit f34f02505e32c1993c6a782b6814232cbfc74e36; upstream path src/devices/cpu/sm510.
// license:BSD-3-Clause
// copyright-holders:hap
//! The Sharp SM511: the SM510 machine with a melody controller (`03-game-and-watch.md` §2 —
//! "SM511 adds a 256-byte melody ROM"). The CPU, the RAM, the LCD wiring and the branch
//! encodings are the SM510's, so they live in `sm510.rs`; this file is what the part adds.
//!
//! The melody controller is a small sequencer that plays a command per **note**, where the
//! command is one byte of the 256-byte melody image:
//!
//! | Bits | Meaning |
//! |---|---|
//! | 0-3 | Tone: 0 is a rest, 1 is the stop command, 2-13 pick a row of the datasheet's tone table (fig. 5), 14-15 are unused |
//! | 4 | Octave: set doubles the tone's period |
//! | 5 | Length: set makes the note 32 divider steps long, clear makes it 16 |
//!
//! The sequencer steps on divider bit F7, so a step is 1/256 s and a note is 1/16 s or 1/8 s.
//! While a note is playing, the duty index walks through the four tone-table rows and the part's
//! R pin — the piezo in every Game & Watch that has one — follows the index's low bit, which is
//! the square wave. Commands come only from the image: no real melody ROM can be dumped, so a
//! clean-room image is how the feature is exercised, and the image is optional.
//!
//! Three instructions drive it, from the extended (`0x60`) page: `SME` switches the output on,
//! `RME` off, `TMEL` skips the next instruction when the melody has reached a stop command. `PRE`
//! points the sequencer at a byte, and a fresh image starts at byte 0.
//!
//! What this port keeps from `sm511.cpp`: the tone table verbatim, the duty/step arithmetic, the
//! 8 kHz machine cycle out of reset and its two-step `CLKHI`/`CLKLO` swap. What it drops is the
//! same as `sm510.rs`: no LCD or divider timers of their own, and the bs output is unwired.

use crate::sm510::{Part, Sm510};

/// Program ROM of an SM511: 4,096 bytes, no smaller part exists (`sm511.cpp`'s `program_4k`).
pub const ROM_BYTES: usize = 4096;
/// The melody image: 256 bytes, addressed by seven bits.
pub const MELODY_BYTES: usize = 0x100;
/// Segment pins: the pinout is the SM510's, 32 columns of four commons.
pub const PINS: usize = crate::sm510::PINS;

/// The tone table from the datasheet's fig. 5, one row per duty index: crystal clocks one duty
/// step lasts, for tones 2-13.
const TONE_CYCLES: [u8; 4 * 16] = [
    0, 0, 7, 8, 8, 9, 9, 10, 11, 11, 12, 13, 14, 14, 0, 0, //
    0, 0, 8, 8, 9, 9, 10, 11, 11, 12, 13, 13, 14, 15, 0, 0, //
    0, 0, 8, 8, 9, 9, 10, 10, 11, 12, 12, 13, 14, 15, 0, 0, //
    0, 0, 8, 9, 9, 10, 10, 11, 11, 12, 13, 14, 14, 15, 0, 0, //
];

/// The melody controller: the image, where it has got to, and the state of the note playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Melody {
    rom: [u8; MELODY_BYTES],
    /// Bit 0 is the output enable (SME/RME), bit 1 the stop flag TMEL reads.
    rd: u8,
    /// Divider steps into the current note.
    step_count: u8,
    /// Crystal clocks into the current duty step.
    duty_count: u8,
    /// Which of the tone table's four rows is playing.
    duty_index: u8,
    /// Which byte of the image the sequencer is on.
    address: u8,
}

impl Melody {
    /// A melody image, which must be 256 bytes. Bytes the datasheet does not define are kept
    /// as they are: they play as rests (or, for a byte above 0x3f, as nothing at all).
    pub fn new(rom: &[u8]) -> Result<Melody, String> {
        if rom.len() != MELODY_BYTES {
            return Err(format!(
                "an SM511 melody image is 256 bytes, this one is {}",
                rom.len()
            ));
        }
        let mut melody = Melody {
            rom: [0; MELODY_BYTES],
            rd: 0,
            step_count: 0,
            duty_count: 0,
            duty_index: 0,
            address: 0,
        };
        melody.rom.copy_from_slice(rom);
        Ok(melody)
    }

    /// The byte the sequencer is on.
    pub fn address(&self) -> u8 {
        self.address
    }

    /// The control bits: bit 0 the output enable, bit 1 the stop flag.
    pub fn rd(&self) -> u8 {
        self.rd
    }

    /// True between SME and RME.
    pub fn playing(&self) -> bool {
        self.rd & 1 != 0
    }

    /// PRE x: restart the sequencer at byte x. MAME resets the sequencer's place and its step
    /// counter but leaves the duty phase alone (`sm510op.cpp`'s `op_pre`), so a retriggered note
    /// keeps the tone running instead of clicking.
    pub(crate) fn preset(&mut self, address: u8) {
        self.address = address;
        self.step_count = 0;
    }

    /// SME: output on.
    pub(crate) fn enable(&mut self) {
        self.rd |= 1;
    }

    /// RME: output off.
    pub(crate) fn disable(&mut self) {
        self.rd &= !1;
    }

    /// The part's reset: the output goes off, the sequencer keeps its place (`sm511.cpp`'s
    /// `device_reset`, which clears bit 0 only).
    pub(crate) fn quiet(&mut self) {
        self.rd &= !1;
    }

    /// TMEL: true once when the melody has played a stop command; the flag clears either way.
    pub(crate) fn take_stop(&mut self) -> bool {
        let stopped = self.rd & 2 != 0;
        self.rd &= !2;
        stopped
    }

    /// The sequencer's own bytes in a save state: control, then the step, the duty phase and the
    /// place in the image.
    pub(crate) fn save(&self) -> [u8; 5] {
        [
            self.rd,
            self.step_count,
            self.duty_count,
            self.duty_index,
            self.address,
        ]
    }

    /// Restores [`Melody::save`]'s bytes, every field masked to the width the sequencer reads, so
    /// a blob another tool wrote cannot put a step counter out of its range.
    pub(crate) fn load(&mut self, bytes: &[u8]) {
        self.rd = bytes[0] & 3;
        self.step_count = bytes[1] & 0x1f;
        self.duty_count = bytes[2] & 0x1f;
        self.duty_index = bytes[3] & 3;
        self.address = bytes[4];
    }

    /// One crystal clock, returning the R pin's level: the duty index's low bit while a tone
    /// plays, low for a rest, a stop or an undefined command.
    pub(crate) fn clock(&mut self, div: u16) -> u8 {
        let cmd = self.rom[self.address as usize] & 0x3f;
        let tone = cmd & 0xf;
        let mut out = 0;
        if (2..=13).contains(&tone) {
            out = self.duty_index & self.rd & 1;
            self.duty_count += 1;
            let index = (self.duty_index as usize) << 4 | tone as usize;
            // Bit 4 of the command picks the octave: a set bit halves the period.
            let shift = (!cmd >> 4) & 1;
            if self.duty_count >= TONE_CYCLES[index] << shift {
                self.duty_count = 0;
                self.duty_index = (self.duty_index + 1) & 3;
            }
        } else if tone == 1 {
            self.rd |= 2;
        }
        // The sequencer steps on divider bit F7: 1/256 s per step.
        if div & 0x7f == 0 {
            let mask = if cmd & 0x20 != 0 { 0x1f } else { 0x0f };
            self.step_count = (self.step_count + 1) & mask;
            if self.step_count == 0 {
                self.address = self.address.wrapping_add(1);
            }
        }
        out
    }
}

/// An SM511 with its program ROM and, when the owner has one, its melody image.
pub struct Sm511 {
    core: Sm510,
}

impl Sm511 {
    /// A powered-on SM511. The program must be 4,096 bytes; a melody image, when given, exactly
    /// 256. Without one the part runs its program silently, which is how a machine whose melody
    /// ROM was never dumped still plays (`sm511.cpp` returns early with no image).
    pub fn new(program: &[u8], melody: Option<&[u8]>) -> Result<Sm511, String> {
        if program.len() != ROM_BYTES {
            return Err(format!(
                "an SM511 program ROM is 4,096 bytes, this one is {}",
                program.len()
            ));
        }
        let melody = match melody {
            Some(image) => Some(Melody::new(image)?),
            None => None,
        };
        Ok(Sm511 {
            core: Sm510::with_part(program, Part::Sm511, melody)?,
        })
    }

    /// The ACL pin: the part restarts at its reset vector with the melody switched off.
    pub fn reset(&mut self) {
        self.core.reset();
    }

    /// Runs until at least `cycles` machine cycles are spent and returns how many it spent.
    pub fn run_cycles(&mut self, cycles: u32) -> u32 {
        self.core.run_cycles(cycles)
    }

    /// The program byte the CPU reads at `addr`.
    pub fn rom(&self, addr: u16) -> u8 {
        self.core.rom(addr)
    }

    /// The four bits of RAM at `addr`.
    pub fn ram(&self, addr: u8) -> u8 {
        self.core.ram(addr)
    }

    /// Writes four bits of RAM, for a test setup.
    pub fn write_ram(&mut self, addr: u8, value: u8) {
        self.core.write_ram(addr, value);
    }

    /// The program counter.
    pub fn pc(&self) -> u16 {
        self.core.pc()
    }

    /// The accumulator.
    pub fn acc(&self) -> u8 {
        self.core.acc()
    }

    /// The carry bit, 0 or 1.
    pub fn carry(&self) -> u8 {
        self.core.carry()
    }

    /// The accumulator's low half, the address register's row.
    pub fn bl(&self) -> u8 {
        self.core.bl()
    }

    /// The address register's bank.
    pub fn bm(&self) -> u8 {
        self.core.bm()
    }

    /// The W register the S strobes would carry.
    pub fn w(&self) -> u8 {
        self.core.w()
    }

    /// True after CEND, until an interrupt wakes the part.
    pub fn halted(&self) -> bool {
        self.core.halted()
    }

    /// The 15-bit divider.
    pub fn divider(&self) -> u16 {
        self.core.divider()
    }

    /// The R pin: the piezo, low unless the melody is playing.
    pub fn r_out(&self) -> u8 {
        self.core.r_out()
    }

    /// The piezo as a level.
    pub fn beeper(&self) -> bool {
        self.core.beeper()
    }

    /// How many opcodes this part has no instruction for, and the program has run.
    pub fn illegal_ops(&self) -> u32 {
        self.core.illegal_ops()
    }

    /// The picture: 32 columns of four commons and the display enable.
    pub fn latch(&self) -> crate::sm510::Latch {
        self.core.latch()
    }

    /// The K and BA/B inputs.
    pub fn set_inputs(&mut self, k: u8, ba: bool, b: bool) {
        self.core.set_inputs(k, ba, b);
    }

    /// The melody controller, or None when no image was loaded.
    pub fn melody(&self) -> Option<&Melody> {
        self.core.melody()
    }

    /// The crystal clocks one machine cycle advances: four out of reset, two after CLKHI.
    pub fn clocks_per_cycle(&self) -> u8 {
        self.core.clocks_per_cycle()
    }

    // -- state ----------------------------------------------------------------------------------

    /// The bytes a state of this part takes: the SM510 block plus the melody block
    /// (`sm510::Sm510::STATE_BYTES` + `sm510::Sm510::MELODY_STATE_BYTES`).
    pub const STATE_BYTES: usize = Sm510::STATE_BYTES + Sm510::MELODY_STATE_BYTES;

    /// Writes the part's state, [`Sm511::STATE_BYTES`] long.
    pub fn save_state(&self) -> Vec<u8> {
        self.core.save_state()
    }

    /// Restores what [`Sm511::save_state`] wrote, or says why the bytes are not that.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.core.load_state(bytes)
    }
}
