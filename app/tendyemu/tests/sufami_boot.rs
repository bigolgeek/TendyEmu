//! The Sufami Turbo base cartridge as firmware (`01-addons.md` §1.2, §1.5, §1.7; issue #197).
//!
//! The core's own suite covers the map; this file drives the front end: the base cartridge is a
//! per-game firmware image under `<root>/snes/firmware/`, opening a mini cartridge boots it with the
//! game in socket A, and the base cartridge itself is refused as a game.
//!
//! The base cartridge's own program is the user's file and is never committed. Every image here is
//! synthetic: the base is a 256 KiB LoROM whose reset handler writes $5A through socket A, the mini
//! cartridges are the 14-byte id, a title and filler.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendy_snes::SnesMachine;
use tendy_snes::cart::{SufamiSocket, rom_key};
use tendyemu::app::App;
use tendyemu::config::{self, Config};
use tendyemu::paths::Paths;

/// A scratch folder under the system's temp dir, and its `Paths`: the pattern the other
/// front-end suites use (`temp_dir()/tendyemu-<name>-<pid>`).
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("tendyemu-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder");
        Self { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(&self.root)
    }

    /// Writes `bytes` as a ROM in the scratch folder and hands back its path.
    fn rom(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, bytes).expect("the ROM");
        path
    }

    /// Writes a `config.toml` holding `[section] key = value` pairs.
    fn set(&self, pairs: &[(&str, &str, &str)]) {
        let mut config = Config::new();
        for &(section, key, value) in pairs {
            config.set(section, key, value);
        }
        config::save(&self.paths(), &config).expect("the config");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The base cartridge as fullsnes "Sufami Turbo ROM Images" describes it: 256 KiB, the mini
/// cartridges' id at offset 0, the LoROM header at `$00:FFC0` with `ADD-ON BASE CASSETE` and `$30`,
/// and no checksum. Its reset handler stores $5A through `$20:8000` — socket A's first byte — then
/// spins, so a test can tell the firmware's own program ran.
fn base_rom() -> Vec<u8> {
    let mut base = vec![0u8; 0x4_0000];
    base[..14].copy_from_slice(b"BANDAI SFC-ADX");
    base[0x10..0x1E].copy_from_slice(b"SFC-ADX BACKUP");
    base[0x7FC0..0x7FC0 + 21].fill(b' ');
    base[0x7FC0..0x7FC0 + 19].copy_from_slice(b"ADD-ON BASE CASSETE");
    base[0x7FD5] = 0x30;

    // $00:8100: LDA #$5A : STA $20:8000 : BRA * — the store lands in the fitted mini cartridge.
    let program: &[u8] = &[0xA9, 0x5A, 0x8F, 0x00, 0x80, 0x20, 0x80, 0xFE];
    base[0x100..0x100 + program.len()].copy_from_slice(program);
    for vector in [0x7FEA, 0x7FEE, 0x7FFC] {
        // NMI, IRQ and RESET all go to the handler, so nothing falls into the filler.
        base[vector..vector + 2].copy_from_slice(&0x8100u16.to_le_bytes());
    }
    base
}

/// A mini cartridge: the 14-byte id, a title at `$10`, and filler. 512 KiB, the usual size, so its
/// CRC32 is the one `rom_key` gives it in the drawer.
fn mini(title: &str) -> Vec<u8> {
    let mut image = vec![0xEAu8; 0x8_0000];
    image[..14].copy_from_slice(b"BANDAI SFC-ADX");
    image[0x10..0x10 + 21].fill(b' ');
    let title = title.as_bytes();
    image[0x10..0x10 + title.len()].copy_from_slice(title);
    image
}

/// The Super NES under the app's machine.
fn snes(app: &mut App) -> &mut SnesMachine {
    app.machine_mut()
        .expect("a game")
        .as_any_mut()
        .downcast_mut::<SnesMachine>()
        .expect("a Super NES")
}

#[test]
fn the_base_cartridge_boots_the_fitted_mini_cartridge() {
    let scratch = Scratch::new("sufami-boot");
    let paths = scratch.paths();
    // The user's own base cartridge, where the Firmware setting reads it: `<root>/snes/firmware/`.
    let folder = paths.firmware_dir(SystemKind::Snes);
    fs::create_dir_all(&folder).expect("the firmware folder");
    fs::write(folder.join("sufami_turbo_base.rom"), base_rom()).expect("the base image");
    scratch.set(&[("snes", "firmware", "sufami_turbo_base")]);

    let image = mini("SD GUNDAM");
    let path = scratch.rom("SD Gundam.sfc", &image);
    let mut app = App::new(paths);
    app.open(&path)
        .expect("a mini cartridge opens on its base cartridge");

    // The bar names the game, not the firmware: §1.5's title comes from the mini cartridge's header.
    assert_eq!(app.bar().title.trim_end(), "SD GUNDAM");
    assert_eq!(app.bar().sufami_b, None, "one game, socket A only");

    // The base cartridge's own program ran, and its store landed in socket A's image.
    app.machine_mut().expect("a game").run_frame();
    {
        let core = &mut snes(&mut app).core;
        let slot = core
            .bus
            .cart
            .sufami
            .as_ref()
            .expect("the adaptor is fitted")
            .slots[0]
            .as_ref()
            .expect("socket A holds the game");
        assert_eq!(slot.rom[0], 0x5A, "the firmware wrote through socket A");
        assert_eq!(slot.header.title.trim_end(), "SD GUNDAM");
    }

    // §1.5: the machine *is* its mini cartridge. The drawer's per-game row and the loader's
    // firmware lookup are keyed on this CRC32, so the setting A4 adds is writable for the game.
    let identity = app.machine().expect("a game").cart_identity();
    assert_eq!(identity.title.trim_end(), "SD GUNDAM");
    assert_eq!(
        identity.crc32,
        rom_key(&image).expect("the mini cartridge's key")
    );
}

#[test]
fn a_mini_cartridge_without_the_base_cartridge_is_refused_with_the_spec_s_line() {
    let scratch = Scratch::new("sufami-nobase");
    let path = scratch.rom("SD Gundam.sfc", &mini("SD GUNDAM"));
    let mut app = App::new(scratch.paths());

    let why = app.open(&path).expect_err("no firmware, no boot");
    assert_eq!(
        why,
        "refused: Sufami Turbo mini cartridge needs the base cartridge - set \"Console start-up file\" for this game in Main menu > System > Super NES"
    );

    // The base cartridge is in the folder but the setting still says `none`: the file alone is not
    // the answer, because the folder also holds every DSP dump and nothing says which to run.
    let folder = scratch.paths().firmware_dir(SystemKind::Snes);
    fs::create_dir_all(&folder).expect("the firmware folder");
    fs::write(folder.join("sufami_turbo_base.rom"), base_rom()).expect("the base image");
    let why = app.open(&path).expect_err("still no word");
    assert!(
        why.starts_with("refused: Sufami Turbo mini cartridge needs"),
        "{why}"
    );
}

#[test]
fn the_base_cartridge_itself_is_refused_as_a_game() {
    let scratch = Scratch::new("sufami-firmware");
    let path = scratch.rom("STBIOS.sfc", &base_rom());
    let mut app = App::new(scratch.paths());

    let why = app.open(&path).expect_err("firmware is not a game");
    assert_eq!(
        why,
        "refused: the Sufami Turbo base cartridge is firmware, not a game - set it as \"Console start-up file\" for a mini cartridge in Main menu > System > Super NES"
    );
}

#[test]
fn a_wrong_file_in_the_base_cartridge_slot_is_refused_by_its_header() {
    let scratch = Scratch::new("sufami-wrongfile");
    let paths = scratch.paths();
    let folder = paths.firmware_dir(SystemKind::Snes);
    fs::create_dir_all(&folder).expect("the firmware folder");
    // The right length, the wrong bytes: refused rather than run as the firmware.
    fs::write(folder.join("sufami_turbo_base.rom"), vec![0u8; 0x4_0000]).expect("the image");
    scratch.set(&[("snes", "firmware", "sufami_turbo_base")]);

    let path = scratch.rom("SD Gundam.sfc", &mini("SD GUNDAM"));
    let mut app = App::new(paths);
    let why = app.open(&path).expect_err("not the base cartridge");
    assert!(
        why.starts_with(
            "refused: firmware sufami_turbo_base.rom is not the Sufami Turbo base cartridge"
        ),
        "{why}"
    );
}

#[test]
fn a_socket_b_names_the_second_game_on_the_bar() {
    // §1.5: socket B is named on the bar, nothing more. The two-socket machine is built here the
    // way the loader builds slot A, because the front end opens one game per file.
    let mut base = base_rom();
    base[0x100] = 0xEA; // the base's store to socket A is not what this test reads
    let scratch = Scratch::new("sufami-bar");
    let path = scratch.rom("both.sfc", &mini("GAME A"));

    let mut cart =
        tendy_snes::cart::Cartridge::with_board(base, None, Some(tendy_snes::Board::LoRom))
            .expect("the base cartridge");
    let mut adaptor = tendy_snes::cart::Sufami::new();
    adaptor
        .insert(SufamiSocket::A, mini("GAME A"))
        .expect("socket A");
    adaptor
        .insert(SufamiSocket::B, mini("GAME B"))
        .expect("socket B");
    cart.sufami = Some(adaptor);

    let mut app = App::new(scratch.paths());
    app.open_machine(Box::new(SnesMachine::with_cartridge(cart)), Some(&path));
    assert_eq!(app.bar().title.trim_end(), "GAME A");
    assert_eq!(
        app.bar().sufami_b.as_deref().map(str::trim_end),
        Some("GAME B")
    );
}
