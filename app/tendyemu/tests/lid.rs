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
use tendyemu::states;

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

/// A Nintendo DS cartridge: a 512-byte header with both signature checksums, and the two ARM
/// segments it names (`05-ds.md` §3.1, §3.2): an ARM9 that spins (`b .`) at 0x0200_0000 and
/// `arm7` at 0x0238_0000, the layout `crates/tendy-nds/tests/common` uses.
fn nds_rom_with_arm7(arm7: &[u32]) -> Vec<u8> {
    let mut rom = vec![0u8; 0xA00];
    rom[0x00..0x0C].copy_from_slice(b"HEAD DS TEST");
    rom[0x0C..0x10].copy_from_slice(b"HDDS");
    rom[0x84..0x86].copy_from_slice(&0x200u16.to_le_bytes());
    rom[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes());
    rom[0x24..0x28].copy_from_slice(&0x0200_0000u32.to_le_bytes());
    rom[0x28..0x2C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
    rom[0x2C..0x30].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x30..0x34].copy_from_slice(&0x600u32.to_le_bytes());
    rom[0x34..0x38].copy_from_slice(&0x0238_0000u32.to_le_bytes());
    rom[0x38..0x3C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
    rom[0x3C..0x40].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x200..0x204].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
    for (index, word) in arm7.iter().enumerate() {
        rom[0x600 + index * 4..0x604 + index * 4].copy_from_slice(&word.to_le_bytes());
    }
    rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
    let crc = tendy_nds::header::crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    rom
}

/// The same image with a four-byte zero ARM7 segment.
fn nds_rom() -> Vec<u8> {
    nds_rom_with_arm7(&[0])
}

/// `ldr rd, [pc, #imm]` for the literal at word `literal`, both counted in words from the
/// segment's start (`crates/tendy-nds/tests/common`).
const fn ldr_lit(rd: u32, insn: usize, literal: usize) -> u32 {
    let imm = (literal as u32).wrapping_sub(insn as u32 + 2) * 4;
    0xE59F_0000 | (rd << 12) | imm
}

/// Where the ARM7's reader stores what it sees, in main RAM.
const SCRATCH: u32 = 0x0200_1000;

/// An ARM7 program: every pass copies `EXTKEYIN` to `SCRATCH` and the ARM7's `IF` flags to
/// `SCRATCH + 4`, the same observation the core's lid test makes.
fn arm7_lid_reader() -> Vec<u32> {
    vec![
        ldr_lit(1, 0, 9),  // r1 = 0x0400_0136 (EXTKEYIN)
        ldr_lit(3, 1, 10), // r3 = SCRATCH
        0xE1D1_20B0,       // ldrh r2, [r1]
        0xE1C3_20B0,       // strh r2, [r3]
        ldr_lit(1, 4, 11), // r1 = 0x0400_0214 (ARM7 IF)
        0xE591_2000,       // ldr r2, [r1]
        0xE583_2004,       // str r2, [r3, #4]
        ldr_lit(1, 7, 9),  // r1 = 0x0400_0136 again for the next pass
        0xEAFF_FFF8,       // b back to the ldrh at word 2
        0x0400_0136,
        SCRATCH,
        0x0400_0214,
    ]
}

/// The hinge bit and the ARM7's `IF` flags as the ARM7 last wrote them to main RAM.
fn arm7_saw(app: &App) -> (u16, u32) {
    let machine = app.machine().expect("a game is running");
    let nds = machine
        .as_any()
        .downcast_ref::<tendy_nds::Nds>()
        .expect("the running machine is the DS core");
    let ram = nds.main_ram();
    let at = (SCRATCH - 0x0200_0000) as usize;
    (
        u16::from_le_bytes([ram[at], ram[at + 1]]),
        u32::from_le_bytes(ram[at + 4..at + 8].try_into().unwrap()),
    )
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

/// Runs `ticks` app ticks at 60 Hz and returns how many frames ran (the pacer may owe one on the
/// first tick).
fn ticks(app: &mut App, count: usize) -> u32 {
    (0..count).map(|_| app.tick(1.0 / 60.0)).sum()
}

/// Opens the drawer on the DS page, presses Enter on `label`, then closes it so the app's tick
/// runs frames again.
fn press_row(app: &mut App, label: &str) {
    app.menu_mut().open();
    app.menu_mut().set_level(Level::Emulation);
    app.refresh();
    activate(app, label);
    app.menu_mut().close();
}

/// The lid is input-like: no save state carries it. A load therefore leaves the core's lid where
/// the app's is (it is the app that feeds it, at once and again every frame through
/// `nds::on_frame`), so the lid the game reads is the app's lid — never the one the state was saved
/// with. What the core reports is read back through a synthetic ARM7 that copies `EXTKEYIN` and
/// `IF` into main RAM.
#[test]
fn the_apps_lid_survives_a_state_load_by_reapply() {
    let scratch = Scratch::new("state");
    let rom = scratch.rom("state.nds", &nds_rom_with_arm7(&arm7_lid_reader()));
    let mut app = App::new(scratch.paths());
    app.open(&rom).expect("the DS image opens");

    // Close the lid, then save: the state itself holds no lid.
    press_row(&mut app, "Close lid");
    assert!(ticks(&mut app, 3) > 0, "the app ran a frame");
    assert_eq!(
        arm7_saw(&app).0,
        0x00FF,
        "closed: the hinge bit reads folded"
    );
    states::save_slot(&mut app, 1).expect("slot 1 saves");

    // Open it: the core raises the hinge request, IF bit 22.
    press_row(&mut app, "Open lid");
    ticks(&mut app, 3);
    let (hinge, iflags) = arm7_saw(&app);
    assert_eq!(hinge, 0x007F, "open: the hinge bit reads open");
    assert_ne!(
        iflags & tendy_nds::irq::LID,
        0,
        "opening the lid raised the hinge request"
    );

    // Load the state saved while closed: it holds no lid, the app's lid is still open, and the
    // core reports open.
    states::load_slot(&mut app, 1).expect("slot 1 loads");
    assert!(
        !app.lid_closed(),
        "loading a state leaves the app's lid where it was"
    );
    ticks(&mut app, 3);
    let (hinge, iflags) = arm7_saw(&app);
    assert_eq!(
        hinge, 0x007F,
        "the loaded state carries no lid: the app's open lid holds"
    );
    assert_eq!(
        iflags & tendy_nds::irq::LID,
        0,
        "the state saved before the lid opened had no hinge request"
    );

    // Close the lid, then load the same state again: the load leaves the core's lid as the app's
    // (closed), the frame's reapply keeps it there, and closing raised no hinge request.
    press_row(&mut app, "Close lid");
    ticks(&mut app, 3);
    assert_eq!(arm7_saw(&app).0, 0x00FF, "closed again");
    states::load_slot(&mut app, 1).expect("slot 1 loads again");
    ticks(&mut app, 3);
    let (hinge, iflags) = arm7_saw(&app);
    assert_eq!(
        hinge, 0x00FF,
        "the app's closed lid is reapplied over the loaded state"
    );
    assert_eq!(
        iflags & tendy_nds::irq::LID,
        0,
        "closing the lid raises no hinge request"
    );
}
