//! The CRT pass (#50): presentation only, and the rows that switch it.
//!
//! Every test builds its images in code, so no ROM folder is needed. The pass is checked at the
//! seam the window uses — [`tendyemu::crt::presented`] — and against the app: the machine's frame
//! checksum, the RGBA picture a capture writes and the drawer's rows must be the same whether the
//! filter is on or off.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;

use tendyemu::app::App;
use tendyemu::config::{self, APP};
use tendyemu::crt;
use tendyemu::headless;
use tendyemu::menu::{self, Module, RowKind, Rows};
use tendyemu::paths::Paths;
use tendyemu::screenshot;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        // The binary runs its tests in one process, so the folder needs a tag of its own: two
        // tests with the same name would otherwise share a root and delete each other's ROM.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "tendyemu-filters-{name}-{}-{n}",
            std::process::id()
        ));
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 32 KiB Game Boy cartridge with a valid header checksum.
fn gb_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"FILTERS ");
    rom[0x148] = 0x00;
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// A 32 KiB Game Boy Advance cartridge: a branch at $08000000 and a sound header.
fn gba_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"FILTERS ");
    rom[0xB2] = 0x96;
    let mut x: u8 = 0;
    for byte in &rom[0xA0..=0xBC] {
        x = x.wrapping_sub(*byte);
    }
    rom[0xBD] = x.wrapping_sub(0x19);
    rom
}

/// An iNES cartridge: NOPs in PRG, an empty CHR bank and the vectors at $8000.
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

/// A 32 KiB LoROM cartridge whose header names LoROM.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"FILTERS SNES GAME    ");
    rom[at + 0x15] = 0x20;
    rom[at + 0x16] = 0x00;
    rom[at + 0x17] = 0x05;
    rom
}

/// A 4 KiB synthetic big-endian N64 cartridge.
fn n64_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x1000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"FILTERS N64 TEST    ");
    rom[0x3B..0x3F].copy_from_slice(b"NCPE");
    rom
}

fn all_roms() -> Vec<(&'static str, SystemKind, Vec<u8>)> {
    vec![
        ("filters.gb", SystemKind::Gb, gb_rom()),
        ("filters.gba", SystemKind::Gba, gba_rom()),
        ("filters.nes", SystemKind::Nes, nes_rom()),
        ("filters.sfc", SystemKind::Snes, snes_rom()),
        ("filters.z64", SystemKind::N64, n64_rom()),
    ]
}

/// Always refuses: a stand-in for a driver that will not take the shader, so the CPU fallback is
/// the path every picture in these tests takes.
fn set_crt(scratch: &Scratch, on: bool) {
    let value = if on { "true" } else { "false" };
    config::write_value(&scratch.paths(), APP, "crt_enabled", value)
        .expect("the scratch config is writable");
}

/// Five frames of a machine, the picture and the checksum it made.
fn five_frames(app: &mut App) -> (u64, Vec<u8>) {
    for _ in 0..5 {
        app.machine_mut().expect("a game runs").run_frame();
    }
    let checksum = app.machine().expect("a game runs").frame_checksum();
    let frame = app.frame().expect("a game runs");
    (checksum, frame.rgba.to_vec())
}

/// #50: the filter is presentation. For all five systems the machine's frame checksum, the RGBA
/// picture and the PNG a screenshot writes are identical with the filter on and off.
#[test]
fn crt_keeps_every_systems_frame_and_checksum() {
    for (name, system, bytes) in all_roms() {
        let scratch = Scratch::new(&name.replace('.', "-"));
        let path = scratch.rom(name, &bytes);

        set_crt(&scratch, false);
        let mut app = App::new(scratch.paths());
        assert_eq!(app.open(&path).expect("the image opens"), system);
        let (plain_checksum, plain_picture) = five_frames(&mut app);
        let plain_png = {
            let frame = app.frame().expect("a game runs");
            screenshot::png_rgba(frame.width, frame.height, frame.rgba)
        };

        set_crt(&scratch, true);
        let mut app = App::new(scratch.paths());
        assert_eq!(app.open(&path).expect("the image opens"), system);
        let params = crt::options(&app);
        assert!(params.enabled, "{name}: the stored switch is read");
        let (filtered_checksum, filtered_picture) = five_frames(&mut app);
        let filtered_png = {
            let frame = app.frame().expect("a game runs");
            screenshot::png_rgba(frame.width, frame.height, frame.rgba)
        };

        assert_eq!(
            plain_checksum, filtered_checksum,
            "{name}: the checksum is the machine's frame"
        );
        assert_eq!(
            plain_picture, filtered_picture,
            "{name}: the frame the capture path reads is unfiltered"
        );
        assert_eq!(
            plain_png, filtered_png,
            "{name}: the screenshot is unfiltered"
        );
    }
}

/// #50: the pass never reaches a capture: a screenshot with the filter on is the same file as one
/// with it off, byte for byte.
#[test]
fn crt_never_reaches_captures() {
    let off = Scratch::new("capture-off");
    let on = Scratch::new("capture-on");
    let rom_off = off.rom("filters.nes", &nes_rom());
    let rom_on = on.rom("filters.nes", &nes_rom());

    set_crt(&off, false);
    set_crt(&on, true);

    let mut plain = App::new(off.paths());
    plain.open(&rom_off).expect("the image opens");
    let mut filtered = App::new(on.paths());
    filtered.open(&rom_on).expect("the image opens");
    assert!(crt::options(&filtered).enabled);

    for _ in 0..5 {
        plain.machine_mut().expect("a game runs").run_frame();
        filtered.machine_mut().expect("a game runs").run_frame();
    }
    let plain_path = screenshot::save(&mut plain).expect("the screenshot is written");
    let filtered_path = screenshot::save(&mut filtered).expect("the screenshot is written");
    assert_eq!(
        fs::read(&plain_path).expect("the file is readable"),
        fs::read(&filtered_path).expect("the file is readable"),
        "the filter is not part of a capture"
    );
}

/// #50: the pass would change the picture if it were applied, so the equality above is not
/// vacuous.
#[test]
fn crt_would_change_the_picture() {
    let scratch = Scratch::new("changes");
    let path = scratch.rom("filters.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the image opens");
    let (_, picture) = five_frames(&mut app);
    let params = crt::Params {
        enabled: true,
        ..crt::Params::OFF
    };
    let filtered = crt::presented(&picture, 256, 240, &params).expect("the pass runs");
    assert_ne!(filtered, picture, "the pass darkens rows and columns");
    assert_eq!(filtered.len(), picture.len());
}

/// #50: the drawer's CRT group is offered by every system, the value rows appear only while the
/// switch is on, and the NES composite switch stays with the NES.
#[test]
fn crt_rows_are_the_drawers() {
    for (name, _, bytes) in all_roms() {
        let scratch = Scratch::new(&name.replace('.', "-"));
        let path = scratch.rom(name, &bytes);
        let mut app = App::new(scratch.paths());
        app.open(&path).expect("the image opens");

        let rows = Rows::collect(&app).of(Module::Crt).to_vec();
        assert_eq!(rows[0].label, "CRT filter");
        assert_eq!(rows[0].value, "Off");
        assert_eq!(rows[0].kind, RowKind::Toggle);
        assert!(
            rows.iter().all(|row| row.label != "Scanlines"),
            "{name}: the value rows wait for the switch"
        );
        assert_eq!(
            rows.iter().any(|row| row.label == "Old TV colour bleed"),
            name.ends_with(".nes"),
            "{name}: the composite switch is the NES's own"
        );

        // Turning it on through the row reveals the five values and the same switch.
        assert!(crt::on_row(&mut app, 0, menu::RowAct::Activate));
        let rows = Rows::collect(&app).of(Module::Crt).to_vec();
        let labels: Vec<&str> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels[0], "CRT filter");
        assert_eq!(rows[0].value, "On");
        assert_eq!(
            &labels[1..6],
            &[
                "Scanlines",
                "Mask",
                "Mask strength",
                "Curved screen",
                "Glow"
            ]
        );
        assert_eq!(rows[1].value, "50 %", "the documented default");

        // The mask row steps through the three styles.
        assert!(crt::on_row(&mut app, 2, menu::RowAct::Step(right())));
        assert_eq!(
            Rows::collect(&app).of(Module::Crt)[2].value,
            "Slot",
            "Aperture steps to Slot"
        );

        // Turning it off again leaves only the switch (and the NES's NTSC row).
        assert!(crt::on_row(&mut app, 0, menu::RowAct::Activate));
        let rows = Rows::collect(&app).of(Module::Crt).to_vec();
        assert_eq!(rows[0].value, "Off");
        assert!(rows.iter().all(|row| row.label != "Scanlines"));

        // The composite switch is the NES core's own: the row reaches the running machine.
        if name.ends_with(".nes") {
            let index = rows
                .iter()
                .position(|row| row.label == "Old TV colour bleed")
                .expect("the NES has the composite switch");
            assert!(crt::on_row(&mut app, index, menu::RowAct::Activate));
            let machine = app.machine_mut().expect("a game runs");
            let nes = machine
                .as_any_mut()
                .downcast_mut::<tendy_nes::NesMachine>()
                .expect("the NES machine");
            assert!(nes.ntsc(), "the row switched the core's filter on");
        }
    }
}

fn right() -> tendyemu::settings::Direction {
    tendyemu::settings::Direction::Right
}

/// #50: the shared `[app]` keys round-trip; a key back at its default is dropped from the file;
/// the old `[nes] crt*` keys are read as the fallback; a file from before the keys moved loads
/// unchanged.
#[test]
fn crt_config_round_trips() {
    let scratch = Scratch::new("config");
    let path = scratch.rom("filters.nes", &nes_rom());
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the image opens");

    // The defaults are what the rows show and nothing is written yet.
    let file = || fs::read_to_string(scratch.paths().config_file()).unwrap_or_default();
    assert!(
        !file().contains("crt_enabled"),
        "off is absent, not written"
    );

    assert!(crt::on_row(&mut app, 0, menu::RowAct::Activate));
    assert!(file().contains("crt_enabled = true"), "{}", file());
    assert!(crt::on_row(&mut app, 1, menu::RowAct::Step(right())));
    assert!(file().contains("crt_scanline_strength = 55"), "{}", file());
    assert!(crt::on_row(&mut app, 3, menu::RowAct::Step(right())));
    assert!(file().contains("crt_mask_strength = 40"), "{}", file());

    let config = config::load(&scratch.paths()).config;
    let params = crt::params(&config, Some(SystemKind::Nes));
    assert!(params.enabled);
    assert_eq!(params.scanline_strength, 55);
    assert_eq!(params.mask_strength, 40);

    // Back to a default: the key leaves the file rather than being written as the default.
    assert!(crt::on_row(
        &mut app,
        1,
        menu::RowAct::Step(tendyemu::settings::Direction::Left)
    ));
    assert!(!file().contains("crt_scanline_strength"), "{}", file());
    assert_eq!(
        crt::params(
            &config::load(&scratch.paths()).config,
            Some(SystemKind::Nes)
        )
        .scanline_strength,
        crt::DEFAULT_SCANLINE_STRENGTH
    );

    // The old `[nes]` keys still apply when the shared ones are absent, and the shared key wins.
    let old =
        config::parse("[nes]\ncrt = \"on\"\ncrt_scanline_strength = 60\ncrt_mask = \"slot\"\n")
            .expect("an old file parses");
    assert!(old.notices.is_empty(), "{:?}", old.notices);
    let params = crt::params(&old.config, Some(SystemKind::Nes));
    assert!(params.enabled, "the old `crt = \"on\"` is the switch");
    assert_eq!(params.scanline_strength, 60);
    assert_eq!(params.mask, crt::Mask::Slot);

    let shared = config::parse(
        "[app]\ncrt_enabled = false\ncrt_mask = \"aperture\"\n\n[nes]\ncrt = \"on\"\ncrt_mask = \"slot\"\n",
    )
    .expect("a file with both parses");
    let params = crt::params(&shared.config, Some(SystemKind::Nes));
    assert!(!params.enabled, "the shared key wins over the old one");
    assert_eq!(params.mask, crt::Mask::Aperture);

    // A file from before the move: every key this build knows, none of the new ones.
    let before = "[app]\nscale = 3\nvsync = true\n\n[nes]\npalette = \"\"\nntsc = false\ncrt = \"off\"\nregion = \"auto\"\n";
    let loaded = config::parse(before).expect("a file from 331da81 parses");
    assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
    assert_eq!(
        crt::params(&loaded.config, Some(SystemKind::Nes)),
        crt::Params::OFF,
        "the defaults are the picture that file always had"
    );
}

/// #50: a headless run has no window and no presentation. Its checksum is the machine's own frame,
/// the same one the app reports with the filter on.
#[test]
fn headless_has_no_video_options() {
    let scratch = Scratch::new("headless");
    let path = scratch.rom("filters.nes", &nes_rom());
    let options = headless::Options {
        frames: 20,
        long: 20,
        any_frame: false,
    };
    let sweep = headless::run_file(&path, &options);

    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the image opens");
    set_crt(&scratch, true);
    let mut app2 = App::new(scratch.paths());
    app2.open(&path).expect("the image opens");
    assert!(crt::options(&app2).enabled);
    for _ in 0..20 {
        app.machine_mut().expect("a game runs").run_frame();
        app2.machine_mut().expect("a game runs").run_frame();
    }
    let plain = app.machine().expect("a game runs").frame_checksum();
    let filtered = app2.machine().expect("a game runs").frame_checksum();
    assert_eq!(plain, filtered, "the filter never reaches the machine");
    assert_eq!(
        sweep.checksum, plain,
        "the sweep reports the machine's frame, not a filtered one"
    );
}
