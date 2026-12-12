//! The SM510 core, its page/bank addressing, and Donkey Kong's two glasses
//! (`03-game-and-watch.md` §9).
//!
//! Every program here is assembled by hand: no Game & Watch dump is shippable and no SM510 test
//! ROM is published, so the opcodes are laid out by the test and the expected results are worked
//! out from the part's instruction table.

use tendy_gnw::display::{self, DUAL_HEIGHT, DUAL_WIDTH, OFF, ON, Panel, Segments, render};
use tendy_gnw::sm510::{self, COLUMNS, Latch, ROM_BYTES, Sm510};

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
    /// An empty dump with the program counter at `at`. A real dump starts at 0xdc0, the reset
    /// vector, which is where `Sm510::new` puts the counter.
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
    fn core(&self) -> Sm510 {
        Sm510::new(&self.rom).expect("a 4,096-byte dump")
    }
}

/// Runs the assembled program to its CEND and returns how many cycles it took.
fn run(core: &mut Sm510) -> u32 {
    let mut cycles = 0;
    while !core.halted() {
        cycles += core.run_cycles(1);
        assert!(cycles < 512, "the program did not reach CEND");
    }
    cycles
}

#[test]
fn sm510_alu_and_branch() {
    // The walk itself: power on, the counter is at the part's reset vector, 0xdc0, and one
    // instruction later it is at the next slot of the shift register.
    let mut first = Asm::new(0xdc0);
    first.op(0x00); // SKIP
    let mut core = first.core();
    assert_eq!(core.pc(), 0xdc0, "the reset vector");
    assert_eq!(core.run_cycles(1), 1);
    assert_eq!(core.pc(), 0xde0);

    // Arithmetic: RAM 0 gets 9, then both adds, the complement and the carry chain, with two
    // skips.
    let mut alu = Asm::new(0xdc0);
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
        0x5d, // CEND
    ]);
    let mut core = alu.core();
    // Nineteen one-byte opcodes, skipped ones included: a fetched opcode costs its cycle whether
    // or not it runs.
    assert_eq!(run(&mut core), 19);
    assert_eq!(core.acc(), 3, "14 + 5 = 19, so the low nibble is 3");
    assert_eq!(
        core.carry(),
        0,
        "ADX does not touch the carry, and RC left it clear"
    );
    assert_eq!(core.bl(), 10, "EXBLA moved the carry chain's total into BL");
    assert_eq!(core.illegal_ops(), 0);

    // ROT rotates ACC right through the carry, which the SM5A cannot do.
    let mut rot = Asm::new(0xdc0);
    rot.ops(&[
        0x21, // LAX 1
        0x67, // SC: carry = 1
        0x6b, // ROT: ACC = 1 >> 1 | 1 << 3 = 8, carry = 1
        0x6b, // ROT: ACC = 8 >> 1 | 1 << 3 = 12, carry = 0
        0x5d, // CEND
    ]);
    let mut core = rot.core();
    run(&mut core);
    assert_eq!(core.acc(), 12);
    assert_eq!(core.carry(), 0);

    // The keyboard pins: KTA reads K1-K4, and TB skips while the Beta line is held.
    let mut keys = Asm::new(0xdc0);
    keys.ops(&[
        0x2c, // LAX 12
        0x10, // EXC 0: RAM0 = 12, so the K pins below do not disturb ACC
        0x6a, // KTA: ACC = K
        0x51, // TB: Beta is held, so skip the next
        0x2f, // LAX 15: skipped
        0x5d, // CEND
    ]);
    let mut core = keys.core();
    core.set_inputs(0x5, false, true);
    run(&mut core);
    assert_eq!(core.acc(), 5);

    // A key press wakes the part from halt, the way the K pins and the ACK line do; nothing else
    // does.
    let mut idle = Asm::new(0xdc0);
    idle.op(0x5d); // CEND
    let mut core = idle.core();
    core.run_cycles(4);
    assert!(core.halted());
    core.run_cycles(100);
    assert!(core.halted(), "nothing pressed, nothing wakes");
    core.set_inputs(0x1, false, false);
    core.run_cycles(1);
    assert!(!core.halted(), "a key press wakes the MCU");
    assert_eq!(core.pc(), 0x400, "the wakeup vector");
}

#[test]
fn sm510_page_and_bank() {
    // -- program pages: the reset vector, a long jump, a slot jump, a long call and its return --
    let mut pages = Asm::new(0xdc0);
    pages.ops(&[0x70, 0x00]); // TL 0: page 0, slot 0, so the body starts at 0x000
    pages.at(0x000).ops(&[0x9c]); // T 0x1c: within the slot
    pages.at(0x01c).ops(&[0x7c, 0xb0]); // TML 0x830: page 2, slot 0, low 0x30
    pages.at(0x830).ops(&[0x6e]); // RTN0: back to the slot after the call's two bytes
    pages.at(0x017).ops(&[0x5d]); // CEND
    let mut core = pages.core();
    // 2 + 1 + 2 + 1 cycles: the counter is at 0x017, the slot the call pushed, before CEND runs.
    assert_eq!(core.run_cycles(6), 6);
    assert_eq!(core.pc(), 0x017, "the call returned to the pushed slot");
    core.run_cycles(1);
    assert!(core.halted());

    // -- TM: an indirect call through a pointer byte in page 0 --------------------------------
    let mut indirect = Asm::new(0xdc0);
    indirect.ops(&[0x70, 0x40]); // TL 0x400: page 1, slot 0
    indirect.at(0x400).ops(&[0xc5]); // TM 5: the pointer is the byte at 0x005
    indirect.at(0x005).op(0x45); // page 1, slot 4, low 5
    let mut core = indirect.core();
    core.run_cycles(4);
    assert_eq!(core.pc(), 0x505, "TM 5 branches through 0x005");

    // -- ATPL: the low nibble of the counter comes from ACC ------------------------------------
    let mut computed = Asm::new(0xdc0);
    computed.ops(&[0x26]); // LAX 6
    computed.ops(&[0x78, 0x20]); // TL 0x220: page 0, slot 8, low 0x20
    computed.at(0x220).ops(&[0x03]); // ATPL
    let mut core = computed.core();
    // 1 + 2 + 1 cycles to the end of ATPL.
    core.run_cycles(4);
    assert_eq!(core.pc(), 0x226, "ATPL keeps the counter's high bits");

    // -- RAM banks: LBL is 7 bits of address, LB keeps BM's high bit, SBM arms it for one
    // instruction, and the eight banks do not alias --------------------------------------------
    let mut banks = Asm::new(0xdc0);
    banks.ops(&[
        0x25, // LAX 5
        0x5f, 0x7f, // LBL 0x7f: bank 7, row 15
        0x10, // EXC 0: RAM 7:15 = 5, ACC = 0
        0x29, // LAX 9
        0x5f, 0x0f, // LBL 0x0f: bank 0, row 15
        0x10, // EXC 0: RAM 0:15 = 9
        0x23, // LAX 3
        0x5f, 0x00, // LBL 0x00: bank 0, row 0
        0x02, // SBM: the next instruction sees BM's high bit
        0x10, // EXC 0: RAM 4:0 = 3
        0x26, // LAX 6
        0x10, // EXC 0: RAM 0:0 = 6, because SBM's bit is gone
        0x5d, // CEND
    ]);
    let mut core = banks.core();
    run(&mut core);
    assert_eq!(core.ram(0x00), 6, "bank 0, row 0");
    assert_eq!(core.ram(0x0f), 9, "bank 0, row 15");
    assert_eq!(
        core.ram(0x40),
        3,
        "SBM pointed at bank 4 for one instruction"
    );
    assert_eq!(core.ram(0x7f), 5, "bank 7, row 15");

    // LB x loads the bank bits and the low row bits; it cannot reach BM's high bit, and its two
    // high row bits set rows 12-15.
    let mut lb = Asm::new(0xdc0);
    lb.ops(&[
        0x47, // LB 7: BM = 3, BL = 0xd
        0x4b, // LB 11: BM keeps 3, BL = 0xe
        0x5d, // CEND
    ]);
    let mut core = lb.core();
    run(&mut core);
    assert_eq!(
        core.bm(),
        3,
        "LB sets BM's two low bits and keeps the third"
    );
    assert_eq!(core.bl(), 0xe);
}

#[test]
fn sm510_lcd_latch_registers() {
    // The picture is LCD RAM: two writes and the display enable, and the latch reads what the
    // renderer paints.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[
        0x23, // LAX 3
        0x5f, 0x60, // LBL 0x60: the a-side's first column
        0x10, // EXC 0
        0x21, // LAX 1
        0x5f, 0x70, // LBL 0x70: the b-side's first column
        0x10, // EXC 0
        0x21, // LAX 1
        0x01, // ATBP: the display is on
        0x5d, // CEND
    ]);
    let mut core = asm.core();
    run(&mut core);

    assert_eq!(core.ram(0x60), 3);
    let latch = core.latch();
    assert_eq!(latch.columns[0], 3);
    assert_eq!(latch.columns[16], 1);
    assert!(latch.on, "BP bit 0 is on");
    assert!(latch.lit(0) && latch.lit(1), "column 0, commons 1 and 2");
    assert!(!latch.lit(2) && !latch.lit(3));
    assert!(latch.lit(64), "column 16's first common");

    // BDC follows the carry and switches the display off; the latch keeps its data.
    let mut dark = Asm::new(0xdc0);
    dark.ops(&[
        0x2f, // LAX 15
        0x5f, 0x60, // LBL 0x60
        0x10, // EXC 0: the whole first column
        0x21, // LAX 1
        0x01, // ATBP: display on
        0x67, // SC: carry = 1
        0x6d, // BDC: the bleeder current switches the display off
        0x5d, // CEND
    ]);
    let mut core = dark.core();
    run(&mut core);
    let latch = core.latch();
    assert_eq!(latch.columns[0], 15, "the latch keeps its data");
    assert!(!latch.on, "BDC switched the display off");
    assert!(!latch.lit(0), "a display that is off lights nothing");

    // ATBP with ACC's low bit clear leaves it off.
    let mut off = Asm::new(0xdc0);
    off.ops(&[
        0x2e, // LAX 14
        0x01, // ATBP: bit 0 is clear
        0x5d, // CEND
    ]);
    let mut core = off.core();
    run(&mut core);
    assert!(!core.latch().on);
}

#[test]
fn sm510_rejects_a_dump_of_the_wrong_size() {
    for size in [0, 1024, 1856, 2049, 8192] {
        let dump = vec![0u8; size];
        assert!(
            Sm510::new(&dump).is_err(),
            "{size} bytes is not an SM510 dump"
        );
    }
    // Both sized parts the spec allows.
    for size in [2048, 4096] {
        assert!(Sm510::new(&vec![0u8; size]).is_ok(), "{size} bytes is");
    }

    // A 2 KiB dump is two pages, and a read past them wraps to the start rather than panicking.
    let small = Sm510::new(&[0u8; 2048]).expect("a 2,048-byte dump");
    assert_eq!(small.rom(0x800), 0);
}

/// The pixel at `(x, y)` in an RGBA canvas `width` pixels wide.
fn pixel(rgba: &[u8], width: u16, x: u16, y: u16) -> [u8; 4] {
    let at = (y as usize * width as usize + x as usize) * 4;
    rgba[at..at + 4].try_into().expect("four bytes a pixel")
}

/// Every cell of `panel` is painted with the colour its pin earns.
fn assert_painted(latch: &Latch, panel: &Panel, rgba: &[u8]) {
    for (rect, pin) in panel.cells() {
        let (x, y) = rect.centre();
        let want = if pin.lit(latch) { ON } else { OFF };
        assert_eq!(
            pixel(rgba, panel.width, x, y),
            want,
            "{}: cell at ({x}, {y}) on pin {}",
            panel.id,
            pin.index
        );
    }
}

/// Lit pixels in the rows `top..bottom`.
fn lit_pixels(rgba: &[u8], width: u16, top: u16, bottom: u16) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(at, pixel)| {
            let row = *at as u32 / width as u32;
            **pixel == ON && row >= top as u32 && row < bottom as u32
        })
        .count()
}

/// A latch whose LCD RAM holds `(column, nibble)` pairs, taken from a core the way the real one
/// reads it.
fn latch_of(columns: &[(u8, u8)]) -> Latch {
    let mut core = Sm510::new(&vec![0u8; ROM_BYTES]).expect("a 4,096-byte dump");
    for (column, nibble) in columns {
        core.write_ram(0x60 + column, *nibble);
    }
    core.latch()
}

#[test]
fn dk_two_panels_compose() {
    let panel = display::panel("donkey-kong").expect("Donkey Kong's panel");
    assert_eq!(
        (panel.width, panel.height),
        (DUAL_WIDTH, DUAL_HEIGHT),
        "two glasses, 480×360 each"
    );
    assert_eq!(
        panel.rgba_bytes(),
        DUAL_WIDTH as usize * DUAL_HEIGHT as usize * 4
    );

    // The fold: every cell is wholly above it or wholly below it, and the two glasses are wired
    // to opposite halves of the SM510's latch.
    let cells = panel.cells();
    let fold = DUAL_HEIGHT / 2;
    let (top, bottom): (Vec<_>, Vec<_>) =
        cells.iter().partition(|(rect, _)| rect.y + rect.h <= fold);
    assert!(!top.is_empty() && !bottom.is_empty(), "both glasses print");
    assert_eq!(
        top.len() + bottom.len(),
        cells.len(),
        "no cell straddles the fold"
    );
    for (_, pin) in &top {
        assert!(
            pin.index < 64,
            "the top glass is on the a-side, pin {}",
            pin.index
        );
    }
    for (_, pin) in &bottom {
        assert!(
            pin.index >= 64,
            "the bottom glass is on the b-side, pin {}",
            pin.index
        );
    }

    // The top glass alone: its cells are lit, and the bottom glass is a ghost — not one lit
    // pixel below the fold.
    let top_only = latch_of(&[(0, 0x3)]);
    let mut frame = vec![0u8; panel.rgba_bytes()];
    render(&top_only, panel, &mut frame);
    assert_painted(&top_only, panel, &frame);
    let lit_top = lit_pixels(&frame, panel.width, 0, fold);
    assert!(lit_top > 0, "the top glass lights its cells");
    assert_eq!(
        lit_pixels(&frame, panel.width, fold, DUAL_HEIGHT),
        0,
        "the bottom glass cannot light from the top's pins"
    );

    // The bottom glass alone, on the far side of the latch.
    let bottom_only = latch_of(&[(16, 0xf)]);
    let mut frame = vec![0u8; panel.rgba_bytes()];
    render(&bottom_only, panel, &mut frame);
    assert_painted(&bottom_only, panel, &frame);
    assert!(lit_pixels(&frame, panel.width, fold, DUAL_HEIGHT) > 0);
    assert_eq!(
        lit_pixels(&frame, panel.width, 0, fold),
        0,
        "the top glass cannot light from the bottom's pins"
    );

    // Both at once: the frame is the top glass's rows above the bottom glass's, byte for byte,
    // which is what "compose" means and what would break if the two maps shared a cell.
    let both = latch_of(&[(0, 0x3), (16, 0xf)]);
    let mut composed = vec![0u8; panel.rgba_bytes()];
    render(&both, panel, &mut composed);
    let mut top_frame = vec![0u8; panel.rgba_bytes()];
    render(&top_only, panel, &mut top_frame);
    let mut bottom_frame = vec![0u8; panel.rgba_bytes()];
    render(&bottom_only, panel, &mut bottom_frame);

    let split = fold as usize * DUAL_WIDTH as usize * 4;
    assert_eq!(
        &composed[..split],
        &top_frame[..split],
        "the top rows are the top glass"
    );
    assert_eq!(
        &composed[split..],
        &bottom_frame[split..],
        "the bottom rows are the bottom glass"
    );
    assert!(lit_pixels(&composed, panel.width, 0, fold) > 0);
    assert!(lit_pixels(&composed, panel.width, fold, DUAL_HEIGHT) > 0);

    // And the program writes that latch: two LCD-RAM columns and the display enable, walked to
    // its CEND.
    let mut asm = Asm::new(0xdc0);
    asm.ops(&[
        0x23, // LAX 3
        0x5f, 0x60, // LBL 0x60
        0x10, // EXC 0
        0x21, // LAX 1
        0x5f, 0x70, // LBL 0x70
        0x10, // EXC 0
        0x21, // LAX 1
        0x01, // ATBP
        0x5d, // CEND
    ]);
    let mut core = asm.core();
    run(&mut core);
    assert_eq!(core.latch(), latch_of(&[(0, 0x3), (16, 0x1)]));
    assert_eq!(
        COLUMNS, 32,
        "the a-side's sixteen columns then the b-side's"
    );
    assert_eq!(sm510::PINS, 128, "every column's four commons");
}
