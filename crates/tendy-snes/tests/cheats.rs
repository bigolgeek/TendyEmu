//! The cheat book on a running machine (spec 12 §3.1, §6's `tests/cheats.rs` list).
//!
//! Every image here is built in code: a LoROM board with a short main loop that reads the same ROM
//! byte through both CPU mirrors, reads an SRAM window, and clears the WRAM byte a code patches; an
//! NMI handler at `$8100` copies that WRAM byte out first thing. The NMI vector is the reset entry,
//! so a machine with no code still runs the loop.

use tendy_snes::cart::Cartridge;
use tendy_snes::cheats::{CheatEntry, Code};
use tendy_snes::machine::Machine;

/// Image offset of the header's title, on a LoROM board: `$FFC0` through the board's own map.
const HEADER: usize = 0x7FC0;
/// The ROM byte the main loop reads, at `$00:8123` and `$80:8123`.
const PROBED: usize = 0x0123;
/// The WRAM byte the main loop clears and the NMI handler reads (`$7E:1234`).
const CLEARED: usize = 0x1234;
/// Where the main loop copies its reads, and where the NMI handler copies the patched byte.
const ROM_LOW: usize = 0x200;
const ROM_HIGH: usize = 0x201;
const SRAM_READ: usize = 0x202;
const NMI_SAW: usize = 0x204;

/// The main loop: NMI on, both `$8123` mirrors into WRAM, the SRAM window into WRAM, the cleared
/// WRAM byte, and back to the top.
const PROGRAM: [u8; 33] = [
    0xA9, 0x80, // lda #$80
    0x8D, 0x00, 0x42, // sta $4200      NMI on
    0xAD, 0x23, 0x81, // lda $8123      the bank-0 mirror
    0x8D, 0x00, 0x02, // sta $0200
    0xAF, 0x23, 0x81, 0x80, // lda.l $808123  the $80-bank mirror
    0x8D, 0x01, 0x02, // sta $0201
    0xAF, 0x00, 0x00, 0x70, // lda.l $700000  the SRAM window
    0x8D, 0x02, 0x02, // sta $0202
    0xA9, 0x00, // lda #$00
    0x8D, 0x34, 0x12, // sta $1234      clear the patched WRAM byte
    0x4C, 0x05, 0x80, // jmp $8005
];

/// The NMI handler: the patched WRAM byte, first thing, then `rti`.
const NMI: [u8; 7] = [
    0xAD, 0x34, 0x12, // lda $1234
    0x8D, 0x04, 0x02, // sta $0204
    0x40, // rti
];

/// A LoROM image: the program, the handler, one known ROM byte, and `ram_code`'s SRAM size.
fn image(ram_code: u8) -> Vec<u8> {
    let mut rom = vec![0xEAu8; 0x8000];
    rom[..PROGRAM.len()].copy_from_slice(&PROGRAM);
    rom[0x100..0x100 + NMI.len()].copy_from_slice(&NMI);
    rom[PROBED] = 0x11;
    rom[HEADER..HEADER + 21].copy_from_slice(b"SNES CHEAT TEST      ");
    rom[HEADER + 0x15] = 0x20; // LoROM, slow
    rom[HEADER + 0x16] = 0x00;
    rom[HEADER + 0x17] = 0x08;
    rom[HEADER + 0x18] = ram_code;
    rom[HEADER + 0x19] = 0x01;
    rom[HEADER + 0x1B] = 0;
    // The vectors: the NMI handler at `$8100` on both vector tables (emulation mode reads `$FFFA`,
    // native mode `$FFEA`, and this program never leaves emulation mode), IRQ/BRK and RESET.
    rom[0x7FEA..0x7FEC].copy_from_slice(&0x8100u16.to_le_bytes());
    rom[0x7FFA..0x7FFC].copy_from_slice(&0x8100u16.to_le_bytes());
    rom[0x7FEE..0x7FF0].copy_from_slice(&0x8000u16.to_le_bytes());
    rom[0x7FFC..0x7FFE].copy_from_slice(&0x8000u16.to_le_bytes());
    rom
}

fn boot(ram_code: u8, entries: &[CheatEntry]) -> Machine {
    let cart = Cartridge::new(image(ram_code)).expect("the synthesized cartridge loads");
    let mut machine = Machine::new(cart);
    machine.apply_cheats(entries);
    machine
}

/// The code text that patches the probed ROM byte with `value`: `$00:8123` is the image's `$0123`
/// through the LoROM map.
fn rom_code(value: u8) -> String {
    format!("00{:04X}{value:02X}", PROBED as u16 | 0x8000)
}

fn wram_code(value: u8) -> String {
    format!("7E{CLEARED:04X}{value:02X}")
}

fn on(text: &str) -> CheatEntry {
    CheatEntry {
        text: text.to_string(),
        on: true,
    }
}

/// One frame, then the bytes the program and the handler copied out.
fn run(machine: &mut Machine, frames: u64) -> [u8; 4] {
    for _ in 0..frames {
        machine.run_frame();
    }
    [
        machine.bus.wram[ROM_LOW],
        machine.bus.wram[ROM_HIGH],
        machine.bus.wram[SRAM_READ],
        machine.bus.wram[NMI_SAW],
    ]
}

#[test]
fn rom_code_patches_every_mirror() {
    // Spec §2's first UNVERIFIED and its decision: a code patches the ROM byte, so every CPU
    // address that maps to it through the board reads the patched value.
    let mut plain = boot(0, &[]);
    let seen = run(&mut plain, 1);
    assert_eq!(
        (seen[0], seen[1]),
        (0x11, 0x11),
        "no code: the image's own byte"
    );

    let mut cheated = boot(0, &[on(&rom_code(0x5A))]);
    assert_eq!(cheated.bus.cheats.len(), 1);
    let seen = run(&mut cheated, 1);
    assert_eq!(
        (seen[0], seen[1]),
        (0x5A, 0x5A),
        "$00:8123 and $80:8123 are the one image byte"
    );
}

#[test]
fn sram_code_patches_reads() {
    // A PAR code on an SRAM window: the read patch answers the code's byte on the cartridge's own
    // read path, which is where `Cartridge::read` serves an SRAM window.
    let mut plain = boot(3, &[]);
    assert_eq!(run(&mut plain, 1)[2], 0x00, "the SRAM chip starts zeroed");
    let mut cheated = boot(3, &[on("700000AB")]);
    assert_eq!(run(&mut cheated, 1)[2], 0xAB);
}

#[test]
fn disabled_code_changes_nothing() {
    // The same code switched off: the list builds no patch, so the frame checksum is the no-cheat
    // one. This is the "the book is replaced, not added to" rule at the machine level.
    let mut plain = boot(0, &[]);
    plain.run_frame();
    let wanted = plain.frame_checksum();
    let mut off = boot(
        0,
        &[CheatEntry {
            text: rom_code(0x5A),
            on: false,
        }],
    );
    off.run_frame();
    assert_eq!(off.frame_checksum(), wanted);
    assert!(off.bus.cheats.is_empty());
}

#[test]
fn par_wram_write_lands_before_the_nmi_handler() {
    // Spec §2's second UNVERIFIED and its decision: the WRAM write lands at the start of V-blank
    // (V=225), before the CPU takes the NMI. The main loop clears the byte every pass, so a value
    // the handler sees can only have been written inside the frame's v-blank.
    let mut plain = boot(0, &[]);
    assert_eq!(run(&mut plain, 2)[3], 0x00, "no code: the loop's own zero");
    let mut cheated = boot(0, &[on(&wram_code(0xFF))]);
    assert_eq!(run(&mut cheated, 2)[3], 0xFF);
}

#[test]
fn cheats_are_deterministic() {
    // 600 frames with a WRAM code and a ROM code, twice: the same machine computes the same state
    // both times, because the patch points are fixed and nothing reads a clock. (The picture is
    // blank until the PPU lane's renderer lands, so the digest is over work RAM, not a checksum.)
    let entries = [on(&wram_code(0xFF)), on(&rom_code(0x5A))];
    let digest = |machine: &Machine| {
        machine.bus.wram.iter().fold(0u64, |acc, byte| {
            (acc ^ u64::from(*byte)).wrapping_mul(0x100_0000_01B3)
        })
    };
    let mut first = boot(0, &entries);
    let mut second = boot(0, &entries);
    for _ in 0..600 {
        first.run_frame();
    }
    for _ in 0..600 {
        second.run_frame();
    }
    assert_eq!(digest(&first), digest(&second));
    // And the code is not a no-op: the state is not the no-cheat state.
    let mut plain = boot(0, &[]);
    for _ in 0..600 {
        plain.run_frame();
    }
    assert_ne!(digest(&plain), digest(&first));
}

#[test]
fn state_load_keeps_the_cheat_book() {
    // The book is configuration, not state: `encode_state` does not carry it, so a load leaves the
    // book that is on now, whether or not it is the one that was on at the save.
    let mut machine = boot(0, &[on(&rom_code(0x5A))]);
    let saved = machine.encode_state();
    assert_eq!(machine.bus.cheats.len(), 1);

    // Switch everything off, then load the state: the book stays off, and the read is the image's.
    machine.apply_cheats(&[]);
    machine.decode_state(&saved).expect("the state loads");
    assert!(machine.bus.cheats.is_empty());
    assert_eq!(run(&mut machine, 1)[0], 0x11);

    // The other way round: a book that is on survives a load of a state saved with none.
    let mut plain = boot(0, &[]);
    let plain_state = plain.encode_state();
    plain.apply_cheats(&[on(&rom_code(0x5A))]);
    plain.decode_state(&plain_state).expect("the state loads");
    assert_eq!(plain.bus.cheats.len(), 1);
    assert_eq!(run(&mut plain, 1)[0], 0x5A);
}

#[test]
fn state_version_did_not_move_for_cheats() {
    // The spec's frozen surface: the book is never serialised, so the layout is untouched.
    assert_eq!(tendy_snes::state::STATE_VERSION, 15);
}

#[test]
fn headless_runs_without_cheats() {
    // The frame loop with no list at all: an empty book, and the same machine with an explicitly
    // empty list is byte-for-byte the same run.
    let mut plain = boot(0, &[]);
    assert!(plain.bus.cheats.is_empty());
    let mut empty = boot(0, &[]);
    empty.apply_cheats(&[]);
    for _ in 0..2 {
        plain.run_frame();
        empty.run_frame();
    }
    assert_eq!(plain.checksum, empty.checksum);
}

#[test]
fn a_refused_code_is_noticed_and_not_applied() {
    // A code the book refuses names itself in the notice list and leaves the book empty: here a
    // register address no device can patch, and fullsnes's multi-byte prefix.
    let cart = Cartridge::new(image(0)).expect("the cartridge loads");
    let mut machine = Machine::new(cart);
    let entries = [on("00210001"), on("DEADC0DE")];
    let notices = machine.apply_cheats(&entries);
    assert_eq!(
        notices,
        [
            "cheat 00210001: not patchable",
            "cheat DEADC0DE: unsupported"
        ]
    );
    assert!(machine.bus.cheats.is_empty());
}

#[test]
fn a_code_is_a_patch_and_a_patch_names_its_byte() {
    // The book exposes what it resolved to, so a report can say where a code landed.
    let code = Code::parse(&rom_code(0x5A)).expect("a PAR code");
    assert_eq!(code.summary(), "PAR $00:8123 = $5A");
}
