//! The SM5A core, its LCD latch and the beeper (`03-game-and-watch.md` §9).
//!
//! Every program here is assembled by hand: no Game & Watch dump is shippable and none of the six
//! models has a published test ROM, so the opcodes are laid out by the test and the expected
//! results are worked out from the part's instruction table.

use tendy_gnw::beeper::Beeper;
use tendy_gnw::display;
use tendy_gnw::sm5a::{ROM_BYTES, Sm5a};

/// The program counter's low six bits are a shift register whose input bit is set when bits 0 and
/// 1 match, so a program is not laid out in address order. These are the 63 addresses of a page in
/// the order the MCU walks them; 0x3f is the dead state and is never visited.
const WALK: [u8; 63] = [
    0x00, 0x20, 0x30, 0x38, 0x3c, 0x3e, 0x1f, 0x2f, 0x37, 0x3b, 0x3d, 0x1e, 0x0f, 0x27, 0x33, 0x39,
    0x1c, 0x2e, 0x17, 0x2b, 0x35, 0x1a, 0x0d, 0x06, 0x03, 0x21, 0x10, 0x28, 0x34, 0x3a, 0x1d, 0x0e,
    0x07, 0x23, 0x31, 0x18, 0x2c, 0x36, 0x1b, 0x2d, 0x16, 0x0b, 0x25, 0x12, 0x09, 0x04, 0x22, 0x11,
    0x08, 0x24, 0x32, 0x19, 0x0c, 0x26, 0x13, 0x29, 0x14, 0x2a, 0x15, 0x0a, 0x05, 0x02, 0x01,
];

/// The address the core fetches from next.
fn walk(pc: u16) -> u16 {
    let at = WALK
        .iter()
        .position(|&step| step as u16 == pc & 0x3f)
        .expect("0x3f is the shift register's dead state");
    (pc & !0x3f) | WALK[(at + 1) % WALK.len()] as u16
}

/// A hand assembler: bytes go down along the walk order, so a program reads like the order the MCU
/// runs it in. `at` chooses the page and the first slot.
struct Asm {
    rom: Vec<u8>,
    pc: u16,
}

impl Asm {
    /// An empty dump with the program counter at `at`. A real dump starts at 0x3c0, the reset
    /// vector.
    fn new(at: u16) -> Asm {
        Asm {
            rom: vec![0; ROM_BYTES],
            pc: at,
        }
    }

    /// The next instruction byte.
    fn op(&mut self, byte: u8) -> &mut Asm {
        self.rom[self.pc as usize] = byte;
        self.pc = walk(self.pc);
        self
    }

    /// A run of instruction bytes.
    fn ops(&mut self, bytes: &[u8]) -> &mut Asm {
        for &byte in bytes {
            self.op(byte);
        }
        self
    }

    /// Moves the program counter, to start a routine in another page.
    fn at(&mut self, pc: u16) -> &mut Asm {
        self.pc = pc;
        self
    }

    /// The ROM as a core reads it.
    fn core(&self) -> Sm5a {
        Sm5a::new(&self.rom).expect("a 1,856-byte dump")
    }
}

/// Runs the assembled program to its CEND and returns how many cycles it took.
fn run(core: &mut Sm5a) -> u32 {
    let mut cycles = 0;
    while !core.halted() {
        cycles += core.run_cycles(1);
        assert!(cycles < 256, "the program did not reach CEND");
    }
    cycles
}

#[test]
fn sm5a_alu_and_branch() {
    // The walk itself: one instruction in, the counter is at the next slot of the shift register,
    // not the next address.
    let mut first = Asm::new(0x3c0);
    first.op(0x25); // LAX 5
    let mut core = first.core();
    assert_eq!(core.run_cycles(1), 1);
    assert_eq!(core.pc(), 0x3e0);

    // Arithmetic: RAM 0 gets 9, then both adds, the complement and the carry chain, with two
    // skips. 20 cycles: eighteen one-byte opcodes and the two-byte CEND.
    let mut alu = Asm::new(0x3c0);
    alu.ops(&[
        0x29, // LAX 9: ACC = 9
        0x40, // LB 0: BM = 0, BL = 0
        0x10, // EXC 0: RAM0 = 9, ACC = 0
        0x24, // LAX 4
        0x08, // ADD: ACC = 4 + 9 = 13
        0x0a, // COMA: ACC = 2
        0x67, // SC: carry = 1
        0x2f, // LAX 15
        0x09, // ADD11: 15 + 9 + 1 = 25, carry set, skip the next
        0x27, // LAX 7: skipped
        0x66, // RC: carry = 0
        0x21, // LAX 1
        0x09, // ADD11: 1 + 9 + 0 = 10, carry clear, no skip
        0x0b, // EXBLA: ACC = BL = 0, BL = 10
        0x3a, // ADX 10: 0 + 10, and x = 10 never skips
        0x34, // ADX 4: 10 + 4 = 14, no carry
        0x35, // ADX 5: 14 + 5 = 19, carry, skip the next
        0x22, // LAX 2: skipped
        0x5e, 0x00, // CEND
    ]);
    let end = alu.pc;
    let mut core = alu.core();
    assert_eq!(run(&mut core), 20);
    assert_eq!(core.acc(), 3, "ACC after the ALU block");
    assert_eq!(core.carry(), 0, "the last carry came from ADD11, not ADX");
    assert_eq!(core.bl(), 10, "EXBLA left ACC's old value in BL");
    assert_eq!(core.ram(0x00), 9);
    assert_eq!(core.pc(), end);
    assert_eq!(core.illegal_ops(), 0);

    // The test-and-skip family, including the two input pins. 15 cycles.
    let mut tests = Asm::new(0x3c0);
    tests.ops(&[
        0x66, // RC: carry = 0
        0x52, // TC: skips when there is no carry
        0x2f, // LAX 15: skipped
        0x23, // LAX 3
        0x67, // SC
        0x52, // TC: carry is set, so no skip
        0x24, // LAX 4
        0x5a, // TA0: ACC is not zero, no skip
        0x25, // LAX 5
        0x50, // TAL: the Alpha pin is down, skip
        0x26, // LAX 6: skipped
        0x51, // TB: the Beta pin is up, no skip
        0x27, // LAX 7
        0x5e, 0x00, // CEND
    ]);
    let mut core = tests.core();
    core.set_inputs(0, true, false);
    assert_eq!(run(&mut core), 15);
    assert_eq!(core.acc(), 7);
    assert_eq!(core.carry(), 1);

    // A call and a return: TRS reaches the routine in the 0x400 page, RTN0 comes back to the slot
    // after the call, and the program runs on from there. 10 cycles.
    let mut call = Asm::new(0x3c0);
    call.ops(&[
        0x29, // LAX 9
        0xd0, // TRS 0x10: call 0x410, pushing 0x3f0
        0x21, // LAX 1: the return point
        0x67, // SC
        0x52, // TC: carry is set, so no skip
        0x22, // LAX 2
        0x5e, 0x00, // CEND
    ]);
    let end = call.pc;
    call.at(0x410).ops(&[
        0x24, // LAX 4
        0x6e, // RTN0
    ]);
    let mut core = call.core();
    assert_eq!(run(&mut core), 10);
    assert_eq!(core.acc(), 2, "the program continued past the return");
    assert_eq!(core.pc(), end);

    // SSR sets the page a following TR jumps into, and RTN1 returns and skips one instruction.
    // 9 cycles.
    let mut page = Asm::new(0x3c0);
    page.ops(&[
        0x70, // SSR 0: the next jump takes its page bits from here, not the reset value
        0x84, // TR 4: to 0x004
    ]);
    page.at(0x004).ops(&[
        0x23, // LAX 3
        0xe0, // TRS 0x20: call 0x420, pushing the slot after this one
        0x26, // LAX 6: skipped by RTN1
        0x5e, 0x00, // CEND
    ]);
    let end = page.pc;
    page.at(0x420).ops(&[
        0x25, // LAX 5
        0x6f, // RTN1
    ]);
    let mut core = page.core();
    assert_eq!(run(&mut core), 9);
    assert_eq!(core.acc(), 5, "the skipped LAX never ran");
    assert_eq!(core.pc(), end);
}

#[test]
fn sm5a_lcd_latch_registers() {
    // WR shifts ACC's low three bits into W', WS shifts ACC in with the top bit set, TW copies W'
    // to W, ATBP turns the display on. Together this is the whole picture the renderer draws.
    let mut asm = Asm::new(0x3c0);
    asm.ops(&[
        0x23, // LAX 3
        0x62, // WR: W' = [.., 3]
        0x2a, // LAX 10
        0x63, // WS: W' = [.., 3, 10]
        0x5c, // TW: W = W'
        0x23, // LAX 3
        0x03, // ATBP: BP = 3
        0x5e, 0x00, // CEND
    ]);
    let mut core = asm.core();
    run(&mut core);
    let latch = core.latch();
    let mut want = [0u8; 9];
    want[7] = 3;
    want[8] = 10;
    assert!(latch.on, "BP bit 0 is set");
    assert_eq!(latch.h1, want, "W holds both shifted groups");
    assert_eq!(latch.h2, want, "TW copied W' to W");

    // The digit PLA: BP bit 3 picks the row, and the m' flag ORs into the top row only.
    let mut asm = Asm::new(0x3c0);
    asm.ops(&[
        0x69, // SMF: m' = 1
        0x22, // LAX 2
        0x61, // PDTW: W'[8] = digit(2)
        0x60, // COMCN: BP ^= 8
        0x22, // LAX 2
        0x61, // PDTW: W'[7] = the old W'[8], W'[8] = digit(2) again
        0x5e, 0x00, // CEND
    ]);
    let mut core = asm.core();
    run(&mut core);
    let latch = core.latch();
    assert_eq!(
        latch.h1, [0u8; 9],
        "PTW/TW never ran, so the W latch is clear"
    );
    assert_eq!(latch.h2[7], 0xd, "0xc for ACC 2, plus m'");
    assert_eq!(latch.h2[8], 0x7, "0x7 for ACC 2 on the other row");

    // ATBP with bit 0 clear switches the display off without touching the latched segments.
    let mut asm = Asm::new(0x3c0);
    asm.ops(&[
        0x2a, 0x63, // LAX 10, WS: a segment in W'
        0x22, // LAX 2
        0x03, // ATBP: BP = 2, display off
        0x5e, 0x00, // CEND
    ]);
    let mut core = asm.core();
    run(&mut core);
    let latch = core.latch();
    assert!(!latch.on);
    assert_eq!(latch.h2[8], 10, "the segments are still latched");
}

#[test]
fn sm5a_segment_latch() {
    // The program shifts two groups into W', copies them to W, then turns the display on: what
    // the program wrote is what the latch holds, and the panel lights exactly the segments those
    // pins carry.
    let mut asm = Asm::new(0x3c0);
    asm.ops(&[
        0x23, // LAX 3
        0x62, // WR: W' = [.., 3]
        0x2a, // LAX 10
        0x63, // WS: W' = [.., 3, 10]
        0x5c, // TW: W = W'
        0x23, // LAX 3
        0x03, // ATBP: BP = 3, display on
        0x5e, 0x00, // CEND
    ]);
    let mut core = asm.core();
    run(&mut core);

    let latch = core.latch();
    assert!(latch.on, "BP bit 0 is the display enable");
    let mut want = [0u8; 9];
    want[7] = 3;
    want[8] = 10;
    assert_eq!(latch.h1, want, "the writes landed in W, the H1 row");
    assert_eq!(latch.h2, want, "TW copies W' to W and leaves W' alone");

    // 3 is bits 0 and 1 of group 7; 10 is bits 1 and 3 of group 8 — pins 28, 29, 33 and 35 of
    // the H1 row, which Ball's map wires to four of its playfield segments. The same bits on H2
    // (pins 64 and up) are not on Ball's panel, so four of its cells light and the rest ghost.
    let panel = display::panel("ball").expect("Ball's panel");
    let mut rgba = vec![0u8; panel.rgba_bytes()];
    display::render(&latch, panel, &mut rgba);

    let mut lit = 0;
    for (rect, pin) in panel.cells() {
        let (x, y) = rect.centre();
        let at = (y as usize * panel.width as usize + x as usize) * 4;
        let got: [u8; 4] = rgba[at..at + 4].try_into().expect("four bytes a pixel");
        let want = if pin.lit(&latch) {
            display::ON
        } else {
            display::OFF
        };
        assert_eq!(got, want, "{pin:?} at ({x}, {y})");
        if pin.lit(&latch) {
            lit += 1;
        }
    }
    assert_eq!(lit, 4, "the four set pins Ball's map uses");

    // The display flag is not the latch: switching it off leaves the segments latched and the
    // panel showing only their ghosts.
    let mut off = latch;
    off.on = false;
    display::render(&off, panel, &mut rgba);
    assert!(
        !rgba.as_chunks::<4>().0.contains(&display::ON),
        "nothing lights while the display is off"
    );
}

#[test]
fn sm5a_ram_is_five_banks_of_thirteen() {
    let mut core = Sm5a::new(&[0u8; ROM_BYTES]).unwrap();
    core.write_ram(0x00, 5);
    assert_eq!(core.ram(0x00), 5);
    assert_eq!(core.ram(0x04), 0, "rows are four bits apart, not aliased");
    core.write_ram(0x4c, 9);
    assert_eq!(core.ram(0x4c), 9, "the last row of the last bank");
    assert_eq!(core.ram(0x7c), 9, "banks 5-7 mirror bank 4");
    assert_eq!(core.ram(0x4d), 9, "rows d-f mirror row c");

    // Program ROM is 0x740 bytes and reads past it wrap to its last page.
    let rom: Vec<u8> = (0..ROM_BYTES).map(|byte| byte as u8).collect();
    let core = Sm5a::new(&rom).unwrap();
    assert_eq!(core.rom(0x740), core.rom(0x700));
    assert_eq!(core.rom(0x79f), core.rom(0x71f));
}

#[test]
fn sm5a_rejects_a_dump_of_the_wrong_size() {
    let Err(refusal) = Sm5a::new(&[0u8; 2048]) else {
        panic!("a 2 KiB dump is not an SM5A");
    };
    assert!(refusal.contains("1856"), "{refusal}");
}

#[test]
fn sm5a_atr_drives_the_beeper_pin() {
    let mut asm = Asm::new(0x3c0);
    asm.ops(&[
        0x2f, // LAX 15
        0x01, // ATR: R = 1111, inverted pins stay low
        0x20, // LAX 0
        0x01, // ATR: R = 0000, the pins go high
        0x5e, 0x00, // CEND
    ]);
    let mut core = asm.core();
    assert!(!core.beeper(), "reset leaves the R pins low");
    core.run_cycles(1);
    core.run_cycles(1);
    assert!(!core.beeper(), "R all ones is the pin low");
    core.run_cycles(1);
    core.run_cycles(1);
    assert!(core.beeper(), "R all zeros is the pin high");
    assert_eq!(core.r_out(), 0xf);
}

#[test]
fn beeper_toggles_at_48k() {
    // One second of a 1,024 Hz square wave: sixteen clocks high, sixteen low, 1,024 times.
    let mut beeper = Beeper::new(48_000);
    let mut samples = Vec::new();
    let mut buf = [0.0f32; 512];
    for half in 0..2_048 {
        beeper.advance(16, half % 2 == 0);
        loop {
            let moved = beeper.drain(&mut buf);
            if moved == 0 {
                break;
            }
            samples.extend_from_slice(&buf[..moved]);
        }
    }

    assert_eq!(
        samples.len(),
        48_000,
        "32,768 clocks at 48 kHz is one second"
    );
    let flips = samples
        .windows(2)
        .filter(|pair| (pair[0] > 0.0) != (pair[1] > 0.0))
        .count();
    assert_eq!(
        flips, 2_047,
        "a flip at every half period but the last, which ends the second"
    );
}
