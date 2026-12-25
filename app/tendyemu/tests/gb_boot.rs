//! Game Boy: the console and boot ROM choices apply (issue #88; docs/parity/gb.md; DESIGN §3.4,
//! §6.2).
//!
//! The drawer writes `[gb] console`, `boot_choice` and `boot_rom`. These tests prove an open
//! reads them: forcing Colour on a DMG cartridge paints the compatibility palette, the built-in
//! boot page runs before the cartridge, a bad boot ROM file refuses with its name in the line, a
//! console the cartridge cannot honour falls back to Colour with one notice, and `auto` still
//! follows the header.

use std::fs;
use std::path::PathBuf;

use tendy_core::{Capability, SystemKind};
use tendy_gb::GbMachine;
use tendyemu::app::App;
use tendyemu::config::{self, Config};
use tendyemu::menu::{self, Module, Request, RowAct, Rows};
use tendyemu::paths::Paths;
use tendyemu::settings::{self, Direction, Row};

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-gb-boot-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the scratch ROM is writable");
        path
    }

    /// Writes the settings file the app will read: `(section, key, value)` in order.
    fn set(&self, pairs: &[(&str, &str, &str)]) {
        let mut config = Config::new();
        for (section, key, value) in pairs {
            config.set(section, key, *value);
        }
        config::save(&self.paths(), &config).expect("the config file is writable");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 32 KiB cartridge whose whole background is one solid colour: it fills tile 0 with both
/// bitplanes set (colour 3), turns the LCD on and loops. The picture is therefore one palette
/// entry, so the RGBA of its top-left pixel says which palette the machine drew with.
fn drawn_rom(cgb_flag: u8) -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"PALETTE ");
    rom[0x143] = cgb_flag;
    rom[0x148] = 0x00;
    let code: &[u8] = &[
        0x21, 0x00, 0x80, // LD HL,$8000
        0x06, 0x10, // LD B,$10
        0x3E, 0xFF, // LD A,$FF
        0x22, // LD (HL+),A
        0x05, // DEC B
        0x20, 0xFC, // JR NZ,$FFFC — write all 16 bytes
        0x3E, 0x91, // LD A,$91 — LCD on, BG on
        0xE0, 0x40, // LDH ($FF40),A
        0x18, 0xFE, // JR $FFFE — spin
    ];
    rom[0x150..0x150 + code.len()].copy_from_slice(code);
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// An app with `path` open, or the refusal text.
fn open(scratch: &Scratch, path: &std::path::Path) -> App {
    let mut app = App::new(scratch.paths());
    app.open(path).expect("the cartridge opens");
    app
}

/// Runs `frames` and copies the picture out.
fn picture(app: &mut App, frames: u32) -> Vec<u8> {
    for _ in 0..frames {
        app.machine_mut().expect("a game").run_frame();
    }
    app.machine_mut().expect("a game").frame().rgba.to_vec()
}

/// The Game Boy under the app's machine.
fn gb(app: &mut App) -> &mut GbMachine {
    app.machine_mut()
        .expect("a game")
        .as_any_mut()
        .downcast_mut::<GbMachine>()
        .expect("a Game Boy")
}

/// Where `label` sits among the System page's settings rows, plain or Advanced, as the drawer
/// builds them.
fn row_ref(app: &App, label: &str) -> menu::Ref {
    Rows::collect(app)
        .groups()
        .iter()
        .filter(|group| matches!(group.module, Module::Settings | Module::Advanced))
        .find_map(|group| {
            let index = group.rows.iter().position(|row| row.label == label)?;
            Some(menu::Ref {
                module: group.module,
                index,
            })
        })
        .unwrap_or_else(|| panic!("the System page has a {label:?} row"))
}

/// Steps a settings row right once.
fn step(app: &mut App, label: &str) {
    let at = row_ref(app, label);
    assert!(
        app.request(Request::Row(at, RowAct::Step(Direction::Right))),
        "the {label:?} row takes the step"
    );
}

#[test]
fn forcing_colour_on_a_dmg_game_changes_the_palette() {
    let scratch = Scratch::new("palette");
    let path = scratch.rom("dmg.gb", &drawn_rom(0x00));

    let mut auto = open(&scratch, &path);
    let mono = picture(&mut auto, 6);
    assert_eq!(
        auto.machine().expect("a game").console_name(),
        "Game Boy (DMG)",
        "auto follows the header"
    );

    scratch.set(&[("gb", settings::key(Row::Console), "cgb")]);
    let mut colour = open(&scratch, &path);
    let compat = picture(&mut colour, 6);

    let green = tendy_gb::palette::table(tendy_gb::palette::PaletteName::DmgGreen);
    assert_eq!(&mono[..4], &green[3], "the DMG palette's darkest shade");
    assert_ne!(
        &compat[..4],
        &mono[..4],
        "forcing Colour on a DMG game repaints the picture"
    );

    let cart = tendy_gb::Cartridge::new(drawn_rom(0x00)).expect("a cartridge");
    let triplet =
        tendy_gb::palette::compat_triplet(tendy_gb::cgb::compatibility_selector(&cart.header));
    assert_eq!(
        &compat[..4],
        &tendy_gb::palette::rgb555(triplet.bg[3]),
        "the Colour console's compatibility palette, not the DMG greens"
    );
}

#[test]
fn the_builtin_boot_rom_runs_before_the_cartridge() {
    let scratch = Scratch::new("builtin");
    let path = scratch.rom("dmg.gb", &drawn_rom(0x00));

    let mut off = open(&scratch, &path);
    assert!(
        !gb(&mut off).system().booting(),
        "with no boot page the cartridge starts at once"
    );

    scratch.set(&[("gb", settings::key(Row::BootRom), "builtin")]);
    let mut booted = open(&scratch, &path);
    assert!(
        gb(&mut booted).system().booting(),
        "the built-in page owns the machine before the cartridge"
    );
    for _ in 0..70 {
        booted.machine_mut().expect("a game").run_frame();
    }
    assert!(
        !gb(&mut booted).system().booting(),
        "the built-in page hands over after its 60 frames"
    );
}

#[test]
fn a_bad_boot_rom_file_refuses_by_name() {
    let scratch = Scratch::new("bad-boot");
    let rom = scratch.rom("dmg.gb", &drawn_rom(0x00));
    let boot = scratch.rom("short_boot.bin", &[0u8; 100]);
    scratch.set(&[
        ("gb", settings::key(Row::BootRom), "file"),
        (
            "gb",
            settings::key(Row::BootRomFile),
            &boot.to_string_lossy(),
        ),
    ]);

    let mut app = App::new(scratch.paths());
    let why = app.open(&rom).expect_err("a 100-byte boot ROM refuses");
    assert!(why.starts_with("refused: "), "one refusal line: {why}");
    assert!(why.contains("short_boot.bin"), "the file is named: {why}");
    assert!(
        why.contains("Console start-up file"),
        "the row is named: {why}"
    );
    assert!(!why.contains('\n'), "one line: {why}");
    assert!(app.machine().is_none(), "nothing runs after a refusal");
}

#[test]
fn the_boot_rom_file_runs_when_it_is_the_right_size() {
    let scratch = Scratch::new("good-boot");
    let rom = scratch.rom("dmg.gb", &drawn_rom(0x00));
    let boot = scratch.rom("dmg_boot.bin", &tendy_gb::boot::image());
    scratch.set(&[
        ("gb", settings::key(Row::BootRom), "file"),
        (
            "gb",
            settings::key(Row::BootRomFile),
            &boot.to_string_lossy(),
        ),
    ]);

    let mut app = open(&scratch, &rom);
    assert!(
        gb(&mut app).system().booting(),
        "the file the setting names is the page that runs"
    );
}

#[test]
fn a_console_the_cartridge_cannot_honour_falls_back_with_one_notice() {
    let scratch = Scratch::new("fallback");
    let rom = scratch.rom("colour_only.gbc", &drawn_rom(0xC0));

    for (word, shown) in [("dmg", "DMG"), ("sgb", "SGB")] {
        scratch.set(&[("gb", settings::key(Row::Console), word)]);
        let app = open(&scratch, &rom);
        assert_eq!(
            app.machine().expect("a game").console_name(),
            "Game Boy Color (CGB)",
            "a Colour-only cartridge falls back to the console it names"
        );
        let notice = app.notice().expect("the fallback is reported once");
        assert!(!notice.error, "a fallback is not an error: {notice:?}");
        assert!(
            notice.text.contains("Colour") && notice.text.contains(shown),
            "the notice names both consoles: {}",
            notice.text
        );
        assert!(!notice.text.contains('\n'), "one line: {}", notice.text);
        assert_eq!(
            app.bar().notice.as_deref(),
            Some(notice.text.as_str()),
            "the bar shows the same one line"
        );
    }
}

#[test]
fn the_console_and_boot_rows_reach_the_next_open() {
    let scratch = Scratch::new("rows");
    let rom = scratch.rom("enhanced.gbc", &drawn_rom(0x80));

    let mut app = open(&scratch, &rom);
    assert_eq!(
        app.machine().expect("a game").console_name(),
        "Game Boy Color (CGB)",
        "a CGB-enhanced cartridge boots in colour under auto"
    );

    step(&mut app, "Console");
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get("gb", settings::key(Row::Console)),
        Some("dmg"),
        "the row writes the key the open reads"
    );
    app.open(&rom).expect("the cartridge reopens");
    assert_eq!(
        app.machine().expect("a game").console_name(),
        "Game Boy (DMG)",
        "the saved console choice is the one the next open builds"
    );

    step(&mut app, "Console start-up file");
    assert_eq!(
        config::load(&scratch.paths())
            .config
            .get("gb", settings::key(Row::BootRom)),
        Some("builtin"),
        "the Boot ROM row steps off -> built-in"
    );
    app.open(&rom).expect("the cartridge reopens");
    assert!(
        gb(&mut app).system().booting(),
        "the built-in boot page runs on the next open"
    );
    let labels: Vec<String> = Rows::collect(&app)
        .groups()
        .iter()
        .filter(|group| group.module == Module::Advanced)
        .flat_map(|group| group.rows.iter().map(|row| row.label.clone()))
        .collect();
    assert!(
        !labels.iter().any(|label| label == "Your start-up file"),
        "the file row is hidden while the choice is built-in: {labels:?}"
    );

    step(&mut app, "Console start-up file");
    let labels: Vec<String> = Rows::collect(&app)
        .groups()
        .iter()
        .filter(|group| group.module == Module::Advanced)
        .flat_map(|group| group.rows.iter().map(|row| row.label.clone()))
        .collect();
    assert!(
        labels.iter().any(|label| label == "Your start-up file"),
        "the file row appears when the choice names a file: {labels:?}"
    );
}

#[test]
fn auto_still_follows_the_header() {
    let scratch = Scratch::new("auto");
    let dmg = scratch.rom("dmg.gb", &drawn_rom(0x00));
    let cgb = scratch.rom("colour.gbc", &drawn_rom(0x80));

    let mut app = open(&scratch, &dmg);
    assert_eq!(
        app.machine().expect("a game").console_name(),
        "Game Boy (DMG)"
    );
    assert!(
        !app.machine()
            .expect("a game")
            .capabilities()
            .has(Capability::SgbBorder),
        "auto never picks SGB"
    );

    app.open(&cgb).expect("the colour cartridge opens");
    assert_eq!(
        app.machine().expect("a game").console_name(),
        "Game Boy Color (CGB)"
    );
    assert_eq!(app.system(), Some(SystemKind::Gb));
}

#[test]
fn an_sgb_choice_runs_a_monochrome_cartridge_as_a_super_game_boy() {
    let scratch = Scratch::new("sgb");
    let rom = scratch.rom("dmg.gb", &drawn_rom(0x00));
    scratch.set(&[("gb", settings::key(Row::Console), "sgb")]);

    let app = open(&scratch, &rom);
    assert!(
        app.machine()
            .expect("a game")
            .capabilities()
            .has(Capability::SgbBorder),
        "the SGB console attaches the border"
    );
    assert_eq!(
        app.machine().expect("a game").console_name(),
        "Game Boy (DMG)",
        "SGB is a monochrome machine, not a Colour one"
    );
}
