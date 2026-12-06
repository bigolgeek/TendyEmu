//! The `Machine` wrapper's own mappings (DESIGN §8): what the front end will call, tested
//! outside the imported core's suite.

use tendy_core::{Buttons, Machine};

use tendy_nes::apu::gain::Channel;
use tendy_nes::cart::Region;
use tendy_nes::console::ConsoleConfig;
use tendy_nes::machine_impl::{NesImage, NesMachine};
use tendy_nes::ppu::palette;

use crate::common;

/// A one-song NSF whose PLAY routine starts pulse 1; INIT is a bare RTS.
fn nsf_image() -> Vec<u8> {
    let program: [u8; 22] = [
        0x60, 0xA9, 0xBF, 0x8D, 0x00, 0x40, 0xA9, 0x08, 0x8D, 0x01, 0x40, 0xA9, 0x40, 0x8D, 0x02,
        0x40, 0xA9, 0x00, 0x8D, 0x03, 0x40, 0x60,
    ];
    let mut nsf = vec![0u8; 0x80];
    nsf[0..5].copy_from_slice(b"NESM\x1A");
    nsf[5] = 1;
    nsf[6] = 1;
    nsf[7] = 1;
    nsf[8..10].copy_from_slice(&0x8000u16.to_le_bytes());
    nsf[10..12].copy_from_slice(&0x8000u16.to_le_bytes());
    nsf[12..14].copy_from_slice(&0x8001u16.to_le_bytes());
    nsf.extend_from_slice(&program);
    nsf
}

fn cart() -> NesMachine {
    NesMachine::new(
        common::loop_rom(0, 0),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("the harness's own NROM image loads")
}

fn nsf() -> NesMachine {
    NesMachine::new(
        nsf_image(),
        NesImage::Nsf { song: 1 },
        None,
        ConsoleConfig::default(),
    )
    .expect("the harness's own NSF loads")
}

#[test]
fn nes_buttons_map() {
    let mut machine = cart();
    for (button, bit) in [
        (Buttons::A, 0x01),
        (Buttons::B, 0x02),
        (Buttons::SELECT, 0x04),
        (Buttons::START, 0x08),
        (Buttons::UP, 0x10),
        (Buttons::DOWN, 0x20),
        (Buttons::LEFT, 0x40),
        (Buttons::RIGHT, 0x80),
    ] {
        machine.set_buttons(button);
        assert_eq!(machine.nes.bus.pads[0].buttons, bit);
        assert_eq!(machine.nes.bus.pads[1].buttons, 0, "player 2 is untouched");
    }
    machine.set_buttons(Buttons::A.with(Buttons::START));
    assert_eq!(machine.nes.bus.pads[0].buttons, 0x09);
    machine.set_buttons(Buttons::UP.with(Buttons::DOWN));
    assert_eq!(
        machine.nes.bus.pads[0].buttons, 0,
        "opposing D-pad bits drop"
    );
    machine.set_buttons(Buttons::NONE);
    assert_eq!(machine.nes.bus.pads[0].buttons, 0);
}

#[test]
fn nes_drain_interleaves() {
    let mut machine = nsf();
    machine.set_sample_rate(48_000);
    assert_eq!(machine.sample_rate(), 48_000);
    machine.run_frame();
    machine.run_frame();
    let mut out = vec![0.0f32; 4096 * 2];
    let frames = machine.drain_audio(&mut out);
    assert!(frames > 0, "two frames of APU output");
    assert!(frames <= 4096);
    // An NSF's APU is mono, so the wrapper repeats it on both sides.
    for pair in out[..frames * 2].as_chunks::<2>().0 {
        assert_eq!(pair[0], pair[1]);
    }
    assert_eq!(machine.drain_audio(&mut out), 0, "the buffer drained");
}

#[test]
fn nes_channel_mask_mutes() {
    let mut machine = nsf();
    machine.set_channel_mask(0);
    for channel in Channel::ALL {
        assert_eq!(machine.nes.bus.apu.gain.get(channel), 0.0);
    }
    machine.set_channel_mask(0x3F);
    for channel in Channel::ALL {
        assert_eq!(machine.nes.bus.apu.gain.get(channel), 1.0);
    }
    // Bit 0 is pulse 1; the rest stay silent.
    machine.set_channel_mask(0x01);
    assert_eq!(machine.nes.bus.apu.gain.get(Channel::Pulse1), 1.0);
    for channel in Channel::ALL.into_iter().filter(|c| *c != Channel::Pulse1) {
        assert_eq!(machine.nes.bus.apu.gain.get(channel), 0.0);
    }
}

#[test]
fn nes_disk_side_swaps() {
    // A two-side disk built in code: two 65,500-byte sides, which is all the drive reads to mount
    // and swap. The BIOS buffer is eight kilobytes of zeros — `Fds::new` needs a dump of that
    // length, and nothing here steps the CPU, so no real disk or BIOS file is required.
    let mut image = vec![0u8; 2 * 65_500];
    image[0] = 0x01; // a real side opens with its disk-info block
    let mut machine = NesMachine::new(
        image,
        NesImage::Disk { qd: false },
        Some(vec![0u8; 8192]),
        ConsoleConfig::default(),
    )
    .expect("a synthetic two-side image mounts");
    assert_eq!(machine.disk_side(), Some((0, 2)), "side A of two");
    assert_eq!(machine.next_disk_side(), Some((1, 2)), "advances to side B");
    assert_eq!(machine.disk_side(), Some((1, 2)));
    assert_eq!(machine.next_disk_side(), Some((0, 2)), "wraps to side A");
}

/// Build a cartridge machine whose header asks for `timing` (NES 2.0 byte 12: 0 NTSC, 1 PAL,
/// 2 multi, 3 Dendy).
fn machine_for_timing(timing: u8) -> NesMachine {
    NesMachine::new(
        common::loop_rom(0x08, timing),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("the harness's own NROM image loads")
}

#[test]
fn the_cartridge_region_selects_its_colour_table() {
    // Index $16 (a red hue) is documented differently by the 2C02 and 2C07 tables, so a machine
    // wired to the wrong table renders a different first pixel.
    let index = 0x16u8;
    let ntsc = palette::builtin_rgba_table(Region::Ntsc)[usize::from(index)];
    assert_ne!(
        palette::builtin_rgba_table(Region::Pal)[usize::from(index)],
        ntsc,
        "index ${index:02X} must differ between the tables"
    );
    for (timing, region) in [(0u8, Region::Ntsc), (1, Region::Pal), (3, Region::Dendy)] {
        let mut machine = machine_for_timing(timing);
        assert_eq!(machine.nes.region(), region);
        // Paint one PPU colour index across the framebuffer and let `frame()` convert it.
        machine.nes.bus.ppu.framebuffer.fill(index);
        machine.nes.bus.ppu.emphasis.fill(0);
        let expected = palette::builtin_rgba_table(region)[usize::from(index)];
        let frame = machine.frame();
        assert!(
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel == &expected),
            "{region:?} rendered a colour outside its table"
        );
    }
}

#[test]
fn a_loaded_palette_still_overrides_the_region_default() {
    let mut machine = machine_for_timing(1);
    machine.nes.bus.ppu.framebuffer.fill(0x16);
    machine.nes.bus.ppu.emphasis.fill(0);
    machine.set_palette([[0x12, 0x34, 0x56, 255]; 512]);
    let frame = machine.frame();
    assert!(
        frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p == &[0x12, 0x34, 0x56, 255])
    );
}

/// A UNIF image around the harness's NROM program, in the shape the format defines: a 32-byte
/// header then Type+Length+Value chunks (https://www.nesdev.org/wiki/UNIF). `board` is the
/// `MAPR` name the image claims.
fn unif_image(board: &str) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
    }
    let ines = common::loop_rom(0, 0);
    let mut image = Vec::new();
    image.extend_from_slice(b"UNIF");
    image.extend_from_slice(&7u32.to_le_bytes()); // revision
    image.extend_from_slice(&[0; 24]);
    chunk(&mut image, b"MAPR", format!("{board}\0").as_bytes());
    chunk(&mut image, b"PRG0", &ines[16..16 + 16_384]);
    chunk(&mut image, b"CHR0", &ines[16 + 16_384..]);
    image
}

#[test]
fn a_unif_image_opens_and_runs_its_named_board() {
    // The same program in iNES shape: the UNIF file must open as that cartridge, not at all.
    let ines = NesMachine::new(
        common::loop_rom(0, 0),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("the iNES control image loads");
    let mut unif = NesMachine::new(
        unif_image("NES-NROM"),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("a UNIF image opens");
    assert_eq!(unif.cart_storage(), "mapper 0", "the MAPR board runs");
    assert_eq!(
        unif.cart_identity().crc32,
        ines.cart_identity().crc32,
        "the UNIF and iNES copies of the program are one cartridge"
    );
    unif.run_frame();
}

#[test]
fn a_unif_board_this_crate_cannot_build_is_named() {
    let err = NesMachine::new(
        unif_image("UNKNOWN-BOARD"),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .err()
    .expect("an unknown board is refused");
    assert!(
        err.contains("UNKNOWN-BOARD"),
        "the refusal names the board: {err}"
    );
}

#[test]
fn cropping_the_overscan_hides_pixels_and_changes_no_emulated_state() {
    let mut control = cart();
    let mut machine = cart();
    for _ in 0..3 {
        control.run_frame();
        machine.run_frame();
    }
    let full: Vec<u8> = machine.frame().rgba.to_vec();
    assert_eq!(full.len(), 256 * 240 * 4);

    machine.set_crop(8, 8, 8);
    assert_eq!(
        machine.crop(),
        tendy_nes::Crop {
            top: 8,
            bottom: 8,
            side: 8
        }
    );
    let frame = machine.frame();
    assert_eq!(
        (frame.width, frame.height),
        (240, 224),
        "the window shrinks"
    );
    let cropped = frame.rgba.to_vec();
    for row in 0..224 {
        let start = ((row + 8) * 256 + 8) * 4;
        assert_eq!(
            &cropped[row * 240 * 4..(row + 1) * 240 * 4],
            &full[start..start + 240 * 4],
            "row {row} is the uncropped row"
        );
    }

    // The hidden rows still emulate: a cropped machine and one that never cropped produce the
    // same picture from here on.
    machine.run_frame();
    control.run_frame();
    assert_eq!(
        machine.frame_checksum(),
        control.frame_checksum(),
        "the crop changed emulated state"
    );
}

#[test]
fn a_crop_that_would_hide_the_whole_picture_keeps_one_row_and_two_columns() {
    let mut machine = cart();
    machine.set_crop(u32::MAX, u32::MAX, u32::MAX);
    assert_eq!(
        machine.crop(),
        tendy_nes::Crop {
            top: 239,
            bottom: 0,
            side: 127
        }
    );
    let frame = machine.frame();
    assert_eq!((frame.width, frame.height), (2, 1));
    assert_eq!(frame.rgba.len(), 2 * 4);
}
