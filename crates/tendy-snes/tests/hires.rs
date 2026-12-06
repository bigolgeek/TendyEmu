//! The two picture shapes #68 asks for, from a code-built cartridge: 512x224 in a hi-res BG mode
//! and 256x239 with overscan on (snes.nesdev.org "PPU registers", SETINI: "enables the full 239
//! line picture ... instead of only 224"; "doubles the horizontal output resolution from 256 to
//! 512 pixels").

mod common;

use tendy_snes::Machine;
use tendy_snes::cart::Cartridge;

/// `BGMODE` and `SETINI` written from the S-CPU, then a jump back to the top. `$2121`/`$2122` put
/// colour 0 (the backdrop) at `$001F`, so a drawn row is a known word and not black.
fn program(bgmode: u8, setini: u8) -> Vec<u8> {
    vec![
        0xE2, 0x20, // sep #$20      8-bit A
        0xA9, 0x0F, 0x8D, 0x00, 0x21, // lda #$0F; sta $2100  brightness 15, no forced blank
        0xA9, 0x00, 0x8D, 0x21, 0x21, // lda #$00; sta $2121  CGADD = 0
        0xA9, 0x1F, 0x8D, 0x22, 0x21, // lda #$1F; sta $2122  red
        0xA9, 0x00, 0x8D, 0x22, 0x21, // lda #$00; sta $2122  green/blue
        0xA9, bgmode, 0x8D, 0x05, 0x21, // lda #<mode>; sta $2105
        0xA9, 0x01, 0x8D, 0x2C, 0x21, // lda #$01; sta $212C   main screen: BG1
        0x8D, 0x2D, 0x21, // sta $212D              sub screen: BG1
        0xA9, setini, 0x8D, 0x33, 0x21, // lda #<setini>; sta $2133
        0x4C, 0x00,
        0x80, // jmp $8000             round again, so a late first sample still applies
    ]
}

fn machine(bgmode: u8, setini: u8) -> Machine {
    let rom = common::synth_lorom(0x8000, &program(bgmode, setini));
    let cart = Cartridge::new(rom).expect("the synthesized cartridge loads");
    Machine::new(cart)
}

/// Three frames: the picture's size is sampled on each frame's first visible line, and the program
/// writes the registers a few dozen clocks after reset, so frame 1 may still be the default shape.
fn three_frames(machine: &mut Machine) {
    for _ in 0..3 {
        machine.run_frame();
    }
}

#[test]
fn mode5_frame_is_512_by_224() {
    let mut machine = machine(0x05, 0x00);
    three_frames(&mut machine);
    assert_eq!(
        machine.frame_size(),
        (512, 224),
        "BGMODE 5 forces high resolution: the frame is 512 dots wide"
    );
    assert_eq!(machine.frame().len(), 512 * 224);
    // One finished line: the left and right 256 columns are the two halves of the same row.
    let row = &machine.frame()[..512];
    assert_eq!(row.len(), 512);
    assert!(
        row.iter().all(|&pixel| pixel == 0x001F),
        "the backdrop is drawn across the whole 512-dot line, not two 128-dot halves"
    );
    // The last word of the frame: a row written at the 256-dot stride would never reach it, so
    // this pins the frame's own stride as well as its size.
    let last = machine.frame().len() - 1;
    assert_eq!(machine.frame()[last], 0x001F, "the last line is drawn too");
}

#[test]
fn pseudo_hires_frame_is_512_wide() {
    // SETINI bit 3 in a 256-dot mode: both screens sample the same dots and the columns interleave.
    let mut machine = machine(0x01, 0x08);
    three_frames(&mut machine);
    assert_eq!(machine.frame_size(), (512, 224));
}

#[test]
fn overscan_frame_is_239_lines() {
    let mut machine = machine(0x01, 0x04);
    three_frames(&mut machine);
    assert_eq!(
        machine.frame_size(),
        (256, 239),
        "SETINI bit 2 is the 239-line picture"
    );
    assert_eq!(machine.frame().len(), 256 * 239);
    // The top and bottom rows are inside the picture: neither is left at the power-on zero.
    let frame = machine.frame();
    assert_eq!(frame[0], 0x001F, "the top row is drawn");
    assert_eq!(
        frame[256 * 238],
        0x001F,
        "the 239th row is drawn, 15 lines below the 224-line picture's last row"
    );
}

#[test]
fn a_plain_frame_stays_256_by_224() {
    let mut machine = machine(0x01, 0x00);
    three_frames(&mut machine);
    assert_eq!(machine.frame_size(), (256, 224));
    assert_eq!(machine.frame().len(), 256 * 224);
}
