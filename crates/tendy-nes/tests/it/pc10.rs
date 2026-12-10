//! The PlayChoice-10 game part's picture and its console name (#59).
//!
//! The cabinet's game part is a whole NES whose PPU is an RGB part holding the NES palette
//! (*Nintendo Playchoice 10 Hardware Description v0.2*, Oliver Achten,
//! `https://archive.nesdev.org/pc10doc.txt`, §Game part: the game part is "100% compatible to the
//! NES game console" and its PPU "holds the same color palette than its NES equivalent"), so an
//! image that declares the console draws through the 2C03 DAC and says so on the bar.
//!
//! These two tests build a header in code and run the machine: nothing here needs the set rule,
//! which `crate::pc10` unit-tests beside the code it tests.

use tendy_core::Machine;
use tendy_nes::console::ConsoleConfig;
use tendy_nes::machine_impl::{NesImage, NesMachine};

/// A 16 KiB PRG / 8 KiB CHR image whose header byte 7 carries the PlayChoice-10 console bit
/// (*iNES* §Flags 7). Every byte is zero, so every background pixel is palette colour 0.
fn playchoice_image() -> Vec<u8> {
    let mut image = vec![
        b'N', b'E', b'S', 0x1A, 1, 1, 0x00, 0x02, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    image.resize(16 + 16384 + 8192, 0);
    image
}

/// A machine from [`playchoice_image`], rendering the background with colour 0 set to `$16`.
fn drawing_machine() -> NesMachine {
    let mut machine = NesMachine::new(
        playchoice_image(),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("the image opens");
    {
        // Palette entry 0 is the backdrop and every tile in the image is colour 0, so entry 0
        // paints the whole picture. `$2001 = $0A` is the background with the left column shown and
        // no sprites, so nothing but the nametable is drawn.
        let (ppu, cart) = machine.nes.bus.ppu_and_cart();
        ppu.ctrl = 0x00;
        ppu.mask = 0x0A;
        ppu.mem_write(cart, 0x3F00, 0x16);
    }
    for _ in 0..2 {
        machine.run_frame();
    }
    machine
}

#[test]
fn a_playchoice_image_draws_through_the_2c03_table() {
    let mut machine = drawing_machine();
    let frame = machine.frame();
    assert_eq!(
        &frame.rgba[0..4],
        &[255, 0, 0, 255],
        "the 2C03 DAC draws $16 as pure red"
    );
    assert_ne!(
        &frame.rgba[0..4],
        &[152, 34, 32, 255],
        "not the composite table's $16"
    );
}

#[test]
fn a_playchoice_machine_names_its_console() {
    let machine = NesMachine::new(
        playchoice_image(),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("the image opens");
    assert_eq!(machine.console_name(), "PlayChoice-10 (NTSC)");
}
