//! The NES power-on rows reach the console (#111, docs/parity/nes.md).
//!
//! Every row writes one `[nes]` key the drawer's Emulation page offers; this file opens a game
//! with a key set and reads the console the app built. A row that reaches nothing fails here.
//!
//! Hardware citations for the values under test:
//! * work RAM "have an unreliable state on power-up and is unchanged after a reset. ... Emulators
//!   often implement a consistent RAM startup state (e.g. all $00 or $FF, or a particular
//!   pattern)" — <https://www.nesdev.org/wiki/CPU_power_up_state> § RAM contents. The three fills
//!   the app offers are its own documented choices, not hardware.
//! * "for a given power-up PPU events can occur on one of three relative alignments with the CPU
//!   clock" — <https://www.nesdev.org/wiki/PPU_frame_timing> § CPU-PPU Clock Alignment. The four
//!   power-on phases (`0`..=`3`) and the app's `random` pick are app options.
//! * "each PPU frame is 341*262=89342 PPU clocks long" — the same page, § Even/Odd Frames; one
//!   overclock line is 341 dots, so `n` lines add `n` x 341/3 CPU cycles to every frame.
//! * <https://www.nesdev.org/wiki/MMC1> § Examples/Reset documents only what a reset *write*
//!   leaves; the wiki states no power-on value for the MMC3's bank registers, so a randomised
//!   power-on bank is an app option, not hardware.

use std::fs;
use std::path::{Path, PathBuf};

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::config;
use tendyemu::paths::Paths;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-nes-power-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch image is writable");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// An iNES cartridge: 16 KiB of PRG (NOPs, reset vector at $8000) and 8 KiB of CHR.
fn nes_rom() -> Vec<u8> {
    let mut rom = vec![b'N', b'E', b'S', 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rom.extend(std::iter::repeat_n(0xEAu8, 16 * 1024));
    rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
    let vectors = 16 + 16 * 1024 - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
}

/// An MMC3 (mapper 4) cartridge whose two 8 KiB PRG banks differ, so the bank at the reset
/// vector's target is visible: bank 0 is `$11`, bank 1 is `$22`, and the vector points at $8000.
fn mmc3_rom() -> Vec<u8> {
    let mut rom = vec![
        b'N', b'E', b'S', 0x1A, 1, 1, 0x41, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    rom.extend(std::iter::repeat_n(0x11u8, 8 * 1024));
    rom.extend(std::iter::repeat_n(0x22u8, 8 * 1024));
    rom.extend(std::iter::repeat_n(0x00u8, 8 * 1024));
    let vectors = 16 + 16 * 1024 - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
}

/// Opens `rom` with each `[nes]` key set, as the drawer's rows would have written it.
fn open_with(scratch: &Scratch, rom: &Path, keys: &[(&str, &str)]) -> App {
    for (key, value) in keys {
        config::write_value(&scratch.paths(), "nes", key, value).expect("the key is stored");
    }
    let mut app = App::new(scratch.paths());
    app.open(rom)
        .expect("the NES core accepts the built-in cart");
    assert_eq!(app.system(), Some(SystemKind::Nes));
    app
}

/// The core's own console, for the byte-level facts the `Machine` trait does not expose.
fn nes(app: &App) -> &tendy_nes::nes::Nes {
    &app.machine()
        .expect("an open game has a machine")
        .as_any()
        .downcast_ref::<tendy_nes::NesMachine>()
        .expect("the NES core")
        .nes
}

fn nes_mut(app: &mut App) -> &mut tendy_nes::nes::Nes {
    &mut app
        .machine_mut()
        .expect("an open game has a machine")
        .as_any_mut()
        .downcast_mut::<tendy_nes::NesMachine>()
        .expect("the NES core")
        .nes
}

/// The PPU's whole position in dots, so a difference survives a scanline boundary.
fn position(app: &App) -> u32 {
    let ppu = &nes(app).bus.ppu;
    u32::from(ppu.scanline) * 341 + u32::from(ppu.dot)
}

/// How far `later` is ahead of `earlier` in dots, within one scanline.
fn dots_between(earlier: u32, later: u32) -> u32 {
    (later + 341 - earlier) % 341
}

#[test]
fn ram_init_fills_the_work_ram() {
    let scratch = Scratch::new("ram");
    let rom = scratch.write("ram.nes", &nes_rom());

    // The default is today's zeroed RAM, exactly as before the row existed.
    let stock = open_with(&scratch, &rom, &[]);
    assert_eq!(nes(&stock).bus.ram, [0x00; 0x800], "the default fill");

    let ones = open_with(&scratch, &rom, &[("ram_init", "ones")]);
    assert_eq!(nes(&ones).bus.ram, [0xFF; 0x800], "the second list fill");

    // `random` is seed-derived, so the seed row repeats it exactly.
    let seeded = open_with(&scratch, &rom, &[("ram_init", "random"), ("seed", "7")]);
    let again = open_with(&scratch, &rom, &[("ram_init", "random"), ("seed", "7")]);
    assert_eq!(
        nes(&seeded).bus.ram,
        nes(&again).bus.ram,
        "one seed, one fill"
    );
    assert!(
        nes(&seeded).bus.ram.iter().any(|&byte| byte != 0),
        "the random fill is not the default fill"
    );
    let other = open_with(&scratch, &rom, &[("ram_init", "random"), ("seed", "8")]);
    assert_ne!(
        nes(&other).bus.ram,
        nes(&seeded).bus.ram,
        "another seed, another fill"
    );
}

#[test]
fn power_on_alignment_offsets_the_ppu_phase() {
    let scratch = Scratch::new("align");
    let rom = scratch.write("align.nes", &nes_rom());

    let zero = open_with(&scratch, &rom, &[("align", "0")]);
    let two = open_with(&scratch, &rom, &[("align", "2")]);
    assert_eq!(
        dots_between(position(&zero), position(&two)),
        2,
        "alignment 2 starts the PPU two dots on"
    );

    // `random` derives the phase from the seed, so one seed replays one phase.
    let drawn = open_with(&scratch, &rom, &[("align", "random"), ("seed", "5")]);
    let drawn_again = open_with(&scratch, &rom, &[("align", "random"), ("seed", "5")]);
    assert_eq!(
        dots_between(position(&zero), position(&drawn)),
        dots_between(position(&zero), position(&drawn_again)),
        "one seed, one phase"
    );
    let phases: Vec<u32> = (0..8)
        .map(|seed| {
            let app = open_with(
                &scratch,
                &rom,
                &[("align", "random"), ("seed", &seed.to_string())],
            );
            dots_between(position(&zero), position(&app))
        })
        .collect();
    assert!(
        phases.windows(2).any(|pair| pair[0] != pair[1]),
        "the seed moves the phase: {phases:?}"
    );
}

#[test]
fn reset_alignment_moves_the_ppu_phase_when_the_button_is_pressed() {
    let scratch = Scratch::new("reset");
    let rom = scratch.write("reset.nes", &nes_rom());

    // `0` is the default and today's behaviour: the reset button leaves the phase alone.
    let mut plain = open_with(&scratch, &rom, &[("reset_align", "0")]);
    let before = position(&plain);
    assert!(plain.reset(), "the reset button runs");
    let plain_move = dots_between(before, position(&plain));

    let mut moved = open_with(&scratch, &rom, &[("reset_align", "3")]);
    let before = position(&moved);
    assert!(moved.reset(), "the reset button runs");
    let moved_move = dots_between(before, position(&moved));
    assert_eq!(
        dots_between(plain_move, moved_move),
        3,
        "reset alignment 3 moves the PPU three dots on ({plain_move} -> {moved_move})"
    );
}

#[test]
fn random_mapper_banks_by_seed() {
    let scratch = Scratch::new("mapper");
    let rom = scratch.write("mapper.nes", &mmc3_rom());

    // The byte at $A000 is the mapper's own bank register, which is a seed-derived bank when the
    // row is on. Without it, the first bank is fixed and every seed reads the same code.
    fn prg_at_a000(app: &mut App) -> u8 {
        nes_mut(app).bus.cart_mut().cpu_read(0xA000)
    }

    let mut stock = open_with(&scratch, &rom, &[("seed", "3")]);
    assert_eq!(
        prg_at_a000(&mut stock),
        0x11,
        "no randomisation: bank 0 at the reset vector's target"
    );

    let banks: Vec<u8> = (0..8u64)
        .map(|seed| {
            let mut app = open_with(
                &scratch,
                &rom,
                &[("random_mapper", "true"), ("seed", &seed.to_string())],
            );
            prg_at_a000(&mut app)
        })
        .collect();
    assert!(
        banks.windows(2).any(|pair| pair[0] != pair[1]),
        "the seed picks the bank: {banks:?}"
    );

    // The seed row repeats the pick.
    let mut again = open_with(&scratch, &rom, &[("random_mapper", "true"), ("seed", "3")]);
    assert_eq!(prg_at_a000(&mut again), banks[3], "one seed, one bank");
}

#[test]
fn a_power_on_row_says_when_it_applies() {
    let scratch = Scratch::new("notice");
    let rom = scratch.write("notice.nes", &nes_rom());
    let mut app = open_with(&scratch, &rom, &[]);

    let at = |app: &App, label: &str| {
        tendyemu::settings::rows(app)
            .iter()
            .position(|row| row.label == label)
            .unwrap_or_else(|| panic!("the Emulation page offers {label}"))
    };
    // A row that can only reach the console at the next open says so.
    let ram = at(&app, "Power-on RAM");
    assert!(tendyemu::settings::on_row(
        &mut app,
        ram,
        tendyemu::menu::RowAct::Step(tendyemu::settings::Direction::Right)
    ));
    let line = app
        .notice()
        .expect("a row change is announced")
        .text
        .clone();
    assert!(line.contains("opened again"), "{line}");
    // The reset row applies at the next reset, and says that instead.
    let reset = at(&app, "Reset alignment");
    assert!(tendyemu::settings::on_row(
        &mut app,
        reset,
        tendyemu::menu::RowAct::Step(tendyemu::settings::Direction::Right)
    ));
    let line = app
        .notice()
        .expect("a row change is announced")
        .text
        .clone();
    assert!(line.contains("next reset"), "{line}");
}

#[test]
fn overclock_lines_lengthen_every_frame() {
    let scratch = Scratch::new("overclock");
    let rom = scratch.write("overclock.nes", &nes_rom());

    /// The cycles of the second frame: the first one from power-on starts mid-frame.
    fn frame_cycles(app: &mut App) -> u32 {
        let machine = app.machine_mut().expect("a machine");
        machine.run_frame();
        machine.run_frame()
    }

    let mut stock = open_with(&scratch, &rom, &[("overclock", "0")]);
    let stock_cycles = frame_cycles(&mut stock);
    let stock_lines = nes(&stock).bus.ppu.lines_per_frame;

    let mut hooked = open_with(&scratch, &rom, &[("overclock", "16")]);
    let hooked_cycles = frame_cycles(&mut hooked);
    let hooked_lines = nes(&hooked).bus.ppu.lines_per_frame;

    assert_eq!(
        hooked_lines - stock_lines,
        16,
        "the knob adds the lines to the frame geometry"
    );
    // 341 PPU dots a line, 3 dots a CPU cycle. `run_frame` stops on an instruction boundary, so
    // a frame's own cycle count carries up to one instruction of slack on either side.
    let expected = u32::from(hooked_lines - stock_lines) * 341 / 3;
    let extra = hooked_cycles.abs_diff(stock_cycles);
    assert!(
        extra.abs_diff(expected) <= 8,
        "16 lines add about {expected} cycles a frame, got {extra}"
    );
}
