//! The DS lid's controls in the drawer (#272): the "Close lid / Open lid" row on the DS page,
//! and the "Lid" key row on the Input page that starts unbound.
//!
//! The ROM is synthetic: a 512-byte header with both signature checksums and two four-byte ARM
//! segments of zeros, the same image the headless test uses.

use std::fs;
use std::path::PathBuf;

use tendy_core::SystemKind;
use tendyemu::app::App;
use tendyemu::keys;
use tendyemu::menu::{self, Entry, Level, RowAct, Rows};
use tendyemu::paths::Paths;

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("tendyemu-lid-{name}-{}", std::process::id()));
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

/// A Nintendo DS cartridge: a 512-byte header with both signature checksums, and the two four-byte
/// ARM segments it names (`05-ds.md` §3.1, §3.2).
fn nds_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x208];
    rom[0x00..0x0C].copy_from_slice(b"HEAD DS TEST");
    rom[0x0C..0x10].copy_from_slice(b"HDDS");
    rom[0x84..0x86].copy_from_slice(&0x200u16.to_le_bytes());
    rom[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes());
    rom[0x24..0x28].copy_from_slice(&0x0200_0000u32.to_le_bytes());
    rom[0x28..0x2C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
    rom[0x2C..0x30].copy_from_slice(&4u32.to_le_bytes());
    rom[0x30..0x34].copy_from_slice(&0x204u32.to_le_bytes());
    rom[0x34..0x38].copy_from_slice(&0x0238_0000u32.to_le_bytes());
    rom[0x38..0x3C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
    rom[0x3C..0x40].copy_from_slice(&4u32.to_le_bytes());
    rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
    let crc = tendy_nds::header::crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    rom
}

/// The index of the item labelled `label` on the drawer's current page.
fn entry_index(app: &App, label: &str) -> usize {
    app.menu()
        .entries()
        .iter()
        .position(|entry| {
            matches!(
                entry,
                Entry::Item(item) if item.row.label == label
            )
        })
        .unwrap_or_else(|| panic!("no `{label}` row on the drawer page"))
}

/// Press Enter on the drawer row `label` and run the request it queues.
fn activate(app: &mut App, label: &str) {
    let at = entry_index(app, label);
    app.menu_mut().select(at);
    assert!(menu::enter(app.menu_mut()), "`{label}` accepts Enter");
    let request = app.take_request().expect("the drawer queued a request");
    assert!(app.request(request), "`{label}` acted on its request");
    app.refresh();
}

/// The Input page row labelled `label`'s value, and its index.
fn key_row(app: &App, label: &str) -> (usize, String) {
    let rows = keys::rows(app);
    let at = rows
        .iter()
        .position(|row| row.label == label)
        .unwrap_or_else(|| panic!("no `{label}` row on the Input page"));
    (at, rows[at].value.clone())
}

#[test]
fn the_ds_page_toggles_the_lid() {
    let scratch = Scratch::new("page");
    let rom = scratch.rom("lid.nds", &nds_rom());
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the DS image opens");
    assert_eq!(app.system(), Some(SystemKind::Nds));

    app.menu_mut().open();
    app.menu_mut().set_level(Level::Emulation);
    app.refresh();
    assert!(
        Rows::collect(&app)
            .groups()
            .iter()
            .flat_map(|group| &group.rows)
            .any(|row| row.label == "Close lid"),
        "the drawer offers a Close lid row while a DS game runs"
    );

    activate(&mut app, "Close lid");
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("lid closed")
    );
    assert!(
        Rows::collect(&app)
            .groups()
            .iter()
            .flat_map(|group| &group.rows)
            .any(|row| row.label == "Open lid"),
        "the row now offers Open lid"
    );

    activate(&mut app, "Open lid");
    assert_eq!(
        app.notice().map(|notice| notice.text.as_str()),
        Some("lid open")
    );
    assert!(
        Rows::collect(&app)
            .groups()
            .iter()
            .flat_map(|group| &group.rows)
            .any(|row| row.label == "Close lid"),
        "the row offers Close lid again"
    );
}

#[test]
fn the_lid_key_starts_unbound_and_writes_key_lid() {
    let scratch = Scratch::new("key");
    let paths = scratch.paths();
    let rom = scratch.rom("key.nds", &nds_rom());
    let mut app = App::new(paths.clone());
    app.open(&rom).expect("the DS image opens");

    let (at, value) = key_row(&app, "Lid");
    assert_eq!(value, "None", "the lid key has no default");
    assert!(keys::on_row(&mut app, at, RowAct::Key("L".into())));
    assert_eq!(
        key_row(&app, "Lid").1,
        "L",
        "the Input page row shows the key just bound"
    );
    assert_eq!(
        app.setting(SystemKind::Nds, "key_lid").as_deref(),
        Some("L"),
        "the binding lives in [ds] key_lid"
    );
    let config = fs::read_to_string(paths.config_file()).expect("config.toml was written");
    assert!(config.contains("key_lid"), "{config}");
    assert!(config.contains("L"), "{config}");
    assert!(
        !paths.keys_file(SystemKind::Nds).exists(),
        "the lid is not a pad button, so keys.txt is untouched"
    );

    // An app key is refused, and the row keeps the key it had.
    assert!(keys::on_row(&mut app, at, RowAct::Key("F1".into())));
    assert_eq!(key_row(&app, "Lid").1, "L");
    assert!(
        app.notice()
            .map(|notice| notice.text.contains("lid keeps its key"))
            .unwrap_or(false),
        "the notice says the lid keeps its key"
    );
}

#[test]
fn the_lid_rows_are_absent_for_other_systems() {
    let scratch = Scratch::new("other");
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"LIDTEST ");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    let path = scratch.rom("game.gb", &rom);
    let mut app = App::new(scratch.paths());
    app.open(&path).expect("the Game Boy cart opens");
    assert!(
        !keys::rows(&app).iter().any(|row| row.label == "Lid"),
        "the Input page has no Lid row for a Game Boy"
    );
    assert!(
        !Rows::collect(&app)
            .groups()
            .iter()
            .flat_map(|group| &group.rows)
            .any(|row| row.label == "Close lid"),
        "no Close lid row for a Game Boy"
    );
}
