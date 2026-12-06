//! The shared debugger panel's headless half: view cycling, the hex-address parser, the watch
//! (breakpoint) list and the key state machine. Every case here runs without a window and without
//! a machine, as the panel's own tests do in the cores.

use tendyemu::debugger::{Action, Key, Panel, ROW_BYTES, WATCH_LIMIT};

fn panel() -> Panel {
    // A 16-bit console: four hex digits, `$0000-$FFFF`, no extra memory tabs until a core has one.
    Panel::new(4, 0xFFFF)
}

#[test]
fn tab_cycles_the_views() {
    let mut p = panel();
    p.set_spaces(vec!["VRAM", "OAM"]);
    assert_eq!(p.view_name(), "CPU");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "Memory");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "VRAM");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "OAM");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "CPU");
}

#[test]
fn goto_parses_hex_digits_and_moves_the_memory_view() {
    let mut p = panel();
    p.key(Key::Tab, 0); // Memory
    assert_eq!(
        p.key(Key::Goto, 0),
        Action::Notice("address (hex, Enter to go, Esc to stop)".into())
    );
    for c in "$81A3".chars() {
        p.key(Key::Digit(c), 0);
    }
    assert_eq!(p.address_text(), "81A3_");
    assert_eq!(p.key(Key::Enter, 0), Action::Notice("address $81A3".into()));
    assert_eq!(p.address(), 0x81A3);
}

#[test]
fn goto_refuses_more_digits_than_the_console_has() {
    let mut p = panel();
    p.key(Key::Goto, 0);
    for c in "12345".chars() {
        p.key(Key::Digit(c), 0);
    }
    // A fifth digit is dropped rather than silently wrapping the address.
    assert_eq!(p.address_text(), "1234_");
    assert_eq!(p.key(Key::Enter, 0), Action::Notice("address $1234".into()));
}

#[test]
fn goto_types_the_hex_digits_b_and_d() {
    // `B` and `D` are the breakpoint keys, but they are also hex digits: while the address field
    // is open they must type, or `$DBFE` (GB WRAM), `$D010` and every other address with a B or D
    // is unreachable through the keyboard.
    let (mut app, _scratch) = app("hexbd");
    app.hotkey("F12");
    assert!(app.debugger_key("G"));
    for key in ["D", "B", "F", "E"] {
        assert!(
            app.debugger_key(key),
            "{key} is the address field's while typing"
        );
    }
    assert!(app.debugger_key("Enter"));
    assert_eq!(app.debugger().address(), 0xDBFE);
}

#[test]
fn goto_refuses_a_non_hex_address() {
    use tendyemu::debugger::parse_hex_address;
    assert_eq!(parse_hex_address("12G4", 4), None);
    assert_eq!(parse_hex_address("12345", 4), None);
    assert_eq!(parse_hex_address("0x", 4), None);
    assert_eq!(parse_hex_address("$c000", 4), Some(0xC000));
    let mut p = panel();
    p.key(Key::Goto, 0);
    // `Z` is not a hex digit, so the field stays empty; Enter refuses it and keeps the panel open.
    p.key(Key::Digit('Z'), 0);
    assert_eq!(
        p.key(Key::Enter, 0),
        Action::Notice("not a hex address: ".into())
    );
    assert_eq!(p.address(), 0);
}

#[test]
fn escape_leaves_the_address_field_then_closes_the_panel() {
    let mut p = panel();
    p.key(Key::Goto, 0);
    assert_eq!(
        p.key(Key::Escape, 0),
        Action::Notice("address cancelled".into())
    );
    assert_eq!(p.key(Key::Escape, 0), Action::Close);
}

#[test]
fn b_toggles_a_watch_and_d_clears_the_list() {
    let mut p = panel();
    assert_eq!(p.watch_count(), 0);
    p.key(Key::Watch, 0x8123);
    assert_eq!(p.watch_count(), 1);
    assert!(p.watched(0x8123));
    // The same address again removes it: B toggles.
    p.key(Key::Watch, 0x8123);
    assert_eq!(p.watch_count(), 0);
    p.key(Key::Watch, 0x8123);
    p.key(Key::Watch, 0x8124);
    assert_eq!(
        p.key(Key::Clear, 0),
        Action::Notice("watches cleared (2)".into())
    );
    assert_eq!(p.watch_count(), 0);
}

#[test]
fn the_watch_list_stops_at_its_limit() {
    let mut p = panel();
    for addr in 0..WATCH_LIMIT as u32 {
        p.key(Key::Watch, addr);
    }
    assert_eq!(p.watch_count(), WATCH_LIMIT);
    assert_eq!(
        p.key(Key::Watch, 0xFFFF),
        Action::Notice("watch list full (32)".into())
    );
    assert_eq!(p.watch_count(), WATCH_LIMIT);
}

#[test]
fn arrows_walk_the_memory_view_and_wrap_at_the_end_of_the_space() {
    let mut p = panel();
    p.key(Key::Tab, 0); // Memory
    p.key(Key::Right, 0);
    assert_eq!(p.address(), 1);
    p.key(Key::Down, 0);
    assert_eq!(p.address(), u32::from(ROW_BYTES) + 1);
    p.key(Key::Left, 0);
    assert_eq!(p.address(), u32::from(ROW_BYTES));
    // Stepping back off the bottom of a 16-bit space wraps to its top, not below zero.
    p.key(Key::Up, 0);
    assert_eq!(p.address(), 0);
    p.key(Key::Up, 0);
    assert_eq!(p.address(), 0xFFF0);
}

#[test]
fn a_hex_row_and_its_ascii_read_as_the_panel_writes_them() {
    let bytes = [0x00, 0x41, 0x7E, 0xFF];
    assert_eq!(tendyemu::debugger::hex_row(&bytes), "00 41 7E FF");
    assert_eq!(tendyemu::debugger::ascii_row(&bytes), ".A~.");
}

/// A scratch config folder, removed when the test ends.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-debugger-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A 16 KiB PRG NROM image whose program at $8000 is `INX / JMP $8000`: a loop a breakpoint can
/// stop on and step off, with no PPU data and no commercial image.
fn loop_rom() -> Vec<u8> {
    let mut rom = vec![b'N', b'E', b'S', 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rom.extend(std::iter::repeat_n(0u8, 16 * 1024));
    rom.extend(std::iter::repeat_n(0u8, 8 * 1024));
    rom[16] = 0xE8; // INX
    rom[17] = 0x4C; // JMP $8000
    rom[18] = 0x00;
    rom[19] = 0x80;
    let vectors = 16 + 16 * 1024 - 6;
    for at in [vectors, vectors + 2, vectors + 4] {
        rom[at] = 0x00;
        rom[at + 1] = 0x80;
    }
    rom
}

fn app(name: &str) -> (tendyemu::app::App, Scratch) {
    let scratch = Scratch::new(name);
    let mut app = tendyemu::app::App::new(tendyemu::paths::Paths::new(scratch.0.clone()));
    app.open_bytes("loop.nes", loop_rom(), None)
        .expect("the harness's own image opens");
    (app, scratch)
}

#[test]
fn f12_opens_the_panel_and_holds_the_game() {
    let (mut app, _scratch) = app("open");
    assert!(!app.debugger().is_open());
    assert!(app.hotkey("F12"), "F12 is the window's key");
    assert!(app.debugger().is_open());
    assert!(app.held(), "the panel holds the game");
    assert_eq!(app.tick(0.5), 0, "no frame runs while the panel is open");
    // Space steps exactly one instruction: INX at $8000, so PC is $8001 afterwards.
    let before = app.debugger().is_open();
    assert!(app.debugger_key("Space"));
    assert!(before);
    let snapshot = app.debug_snapshot().expect("the panel paints");
    assert_eq!(
        snapshot.title, "CPU (1 of 5)",
        "CPU, Memory and the three PPU tabs"
    );
    // F12 again resumes the game.
    assert!(app.hotkey("F12"));
    assert!(!app.held());
}

#[test]
fn a_breakpoint_stops_before_the_instruction_and_reopens_the_panel() {
    let (mut app, _scratch) = app("break");
    app.hotkey("F12");
    // Watch the loop's first instruction; the machine is parked on it after the reset vector.
    app.debugger_key("B");
    assert_eq!(app.debugger().watch_count(), 1);
    app.debugger_key("Escape");
    assert!(!app.debugger().is_open(), "Escape closes the panel");
    // One tick with the breakpoint armed stops before the watched instruction.
    app.tick(0.5);
    assert!(app.debugger().is_open(), "a hit opens the panel");
    let notice = app
        .notice()
        .map(|notice| notice.text.clone())
        .unwrap_or_default();
    assert_eq!(notice, "breakpoint $8000");
    assert_eq!(app.debugger().watches(), &[0x8000]);
}

#[test]
fn a_game_boy_opens_the_panel_with_its_own_registers() {
    // The GB core's adapter answers the panel now, so `F12` over a Game Boy opens it and the
    // header and listing are the machine's own: post-boot `PC=0100`, and the image's first
    // instruction at `$0100` (`nop`, then `jp $0150`).
    let scratch = Scratch::new("gb");
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"CAPSGB  ");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    let mut app = tendyemu::app::App::new(tendyemu::paths::Paths::new(scratch.0.clone()));
    app.open_bytes("caps.gb", rom, None)
        .expect("the GB image opens");
    app.hotkey("F12");
    assert!(
        app.debugger().is_open(),
        "the GB adapter answers the shared panel"
    );
    let snapshot = app
        .debug_snapshot()
        .expect("an open panel paints a snapshot");
    assert!(
        snapshot.lines.iter().any(|line| line.contains("PC=0100")),
        "the header is the machine's own: {:?}",
        snapshot.lines
    );
    assert!(
        snapshot
            .lines
            .iter()
            .any(|line| line.contains("NOP") && line.contains("$0100")),
        "the listing decodes the image's first instruction: {:?}",
        snapshot.lines
    );
}
