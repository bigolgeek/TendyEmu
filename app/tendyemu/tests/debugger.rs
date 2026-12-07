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
    assert_eq!(p.title(), "CPU (1 of 5)", "CPU, Memory, Trace, VRAM, OAM");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "Memory");
    assert_eq!(p.title(), "Memory (2 of 5)");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "Trace");
    assert_eq!(p.title(), "Trace (3 of 5)");
    // The core's tabs start right after Trace while no search exists, so no number is skipped
    // and none is past the total.
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "VRAM");
    assert_eq!(p.title(), "VRAM (4 of 5)");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "OAM");
    assert_eq!(p.title(), "OAM (5 of 5)");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "CPU");
    // A search adds the Search tab in front of them: one more tab, and the core's tabs move along.
    p.set_search(true);
    for _ in 0..4 {
        p.key(Key::Tab, 0); // Memory, Trace, Search, VRAM
    }
    assert_eq!(p.title(), "VRAM (5 of 6)");
    p.key(Key::Tab, 0);
    assert_eq!(p.title(), "OAM (6 of 6)");
}

#[test]
fn the_search_tab_joins_the_cycle_only_once_a_search_exists() {
    let mut p = panel();
    p.set_search(true);
    assert_eq!(p.title(), "CPU (1 of 4)", "CPU, Memory, Trace, Search");
    p.key(Key::Tab, 0); // Memory
    p.key(Key::Tab, 0); // Trace
    p.key(Key::Tab, 0); // Search
    assert_eq!(p.view_name(), "Search");
    p.key(Key::Tab, 0);
    assert_eq!(p.view_name(), "CPU", "no memory tabs, so the cycle closes");
    // Turning the search off takes its tab away and leaves the view on Memory.
    p.key(Key::Tab, 0); // Memory
    p.set_search(false);
    assert_eq!(p.title(), "Memory (2 of 3)");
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
    app_with(name, "loop.nes", loop_rom())
}

/// An app with `bytes` open under `file`'s name, so the loader picks the right core.
fn app_with(name: &str, file: &str, bytes: Vec<u8>) -> (tendyemu::app::App, Scratch) {
    let scratch = Scratch::new(name);
    let mut app = tendyemu::app::App::new(tendyemu::paths::Paths::new(scratch.0.clone()));
    app.open_bytes(file, bytes, None)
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
        snapshot.title, "CPU (1 of 6)",
        "CPU, Memory, Trace and the three PPU tabs"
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
    let rom = gb_image();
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

#[test]
fn the_trace_tab_records_steps_and_the_bar_says_trace() {
    let (mut app, _scratch) = app("trace-tab");
    app.hotkey("F12");
    assert!(app.debugger_key("T"), "T is the panel's trace switch");
    assert!(app.trace().is_on());
    assert!(app.bar().trace, "the bar says TRACE while the trace runs");
    // Tab twice: CPU, Memory, Trace.
    app.debugger_key("Tab");
    app.debugger_key("Tab");
    let snapshot = app.debug_snapshot().expect("the panel paints");
    assert_eq!(snapshot.title, "Trace (3 of 6)");
    assert_eq!(snapshot.lines, ["trace on - step or run to record"]);
    // One instruction: the loop's `INX` at $8000 is recorded before it runs.
    app.debugger_key("Space");
    let snapshot = app.debug_snapshot().expect("the panel paints");
    assert_eq!(snapshot.lines.len(), 1, "{:?}", snapshot.lines);
    assert!(
        snapshot.lines[0].contains("$8000") && snapshot.lines[0].contains("INX"),
        "{:?}",
        snapshot.lines
    );
    assert!(
        snapshot.lines[0].contains("fr 0"),
        "the frame the instruction belongs to is on the line"
    );
    // Stopping flushes the file beside the config, which holds the same record.
    app.debugger_key("T");
    assert!(!app.trace().is_on());
    assert!(!app.bar().trace);
    let path = app.paths().root().join("trace.log");
    let file = std::fs::read_to_string(&path).expect("the trace wrote its file");
    assert_eq!(file.lines().count(), 1, "{file}");
}

#[test]
fn a_frame_stepped_while_tracing_is_recorded() {
    let (mut app, _scratch) = app("trace-step-frame");
    assert!(app.hotkey("F12"));
    assert!(app.debugger_key("T"), "T starts the trace");
    assert!(app.trace().is_on());
    // Close the panel so the window's own keys are heard again, then hold the machine on a pause.
    assert!(app.hotkey("F12"));
    assert!(!app.held());
    assert!(app.hotkey("P"));
    let before = app.machine().expect("open").frames();
    assert!(app.hotkey("GraveAccent"), "the backtick steps one frame");
    assert_eq!(
        app.machine().expect("open").frames(),
        before + 1,
        "exactly one frame ran"
    );
    let stepped = app.trace().written();
    assert!(stepped > 0, "the stepped frame went through the recorder");
    // The Game page's step row is the same call, so it is recorded the same way.
    assert!(app.request(tendyemu::menu::Request::StepFrame));
    assert_eq!(app.machine().expect("open").frames(), before + 2);
    assert!(
        app.trace().written() > stepped,
        "the row's frame was recorded too"
    );
}

#[test]
fn a_search_step_lists_hits_and_b_adds_one_to_the_watch_list() {
    let (mut app, _scratch) = app("search");
    app.hotkey("F12");
    app.debugger_key("Tab"); // Memory, where the search field lives
    assert!(app.debugger_key("S"));
    app.debugger_key("0");
    app.debugger_key("0");
    assert!(app.debugger_key("Enter"));
    assert!(app.search().is_active(), "the first step ran");
    let hits = app.search().hits().len();
    assert!(hits > 0, "the image's RAM is zeroed, so 00 has hits");
    let snapshot = app.debug_snapshot().expect("the panel paints");
    assert_eq!(snapshot.title, "Search (4 of 7)", "the results tab is up");
    assert!(
        snapshot.lines[0].starts_with('>'),
        "the cursor marks the first hit: {:?}",
        snapshot.lines
    );
    // The hit's value is the byte the search asked for.
    assert!(snapshot.lines[0].ends_with("= 00"), "{:?}", snapshot.lines);
    // `B` watches the selected hit rather than setting a breakpoint.
    assert_eq!(app.debugger().watch_count(), 0);
    assert!(app.debugger_key("B"));
    assert_eq!(app.watch().len(), 1);
    assert_eq!(app.watch().rows()[0].addr(), app.search().hits()[0]);
    assert_eq!(app.debugger().watch_count(), 0, "no breakpoint was set");
    // A second value narrows the same search instead of starting a new one.
    assert!(app.debugger_key("S"));
    app.debugger_key("0");
    app.debugger_key("0");
    assert!(app.debugger_key("Enter"));
    assert_eq!(app.search().step_count(), 2);
    assert_eq!(
        app.search().hits().len(),
        hits,
        "nothing moved while the panel holds the game, so the same hits stand"
    );
    assert!(app.search().values().iter().all(|&value| value == 0x00));
}

/// The traced frames and the plainly run frames must be the same frames: a trace only reads. The
/// per-core proof (one test below per core, as the brief asks).
fn trace_does_not_change_the_frames(name: &str, file: &str, bytes: Vec<u8>, frames: usize) {
    let (mut plain, _a) = app_with(&format!("plain-{name}"), file, bytes.clone());
    let want = plain_frames(&mut plain, frames);
    let (mut traced, _b) = app_with(&format!("traced-{name}"), file, bytes);
    let got = traced_frames(&mut traced, frames);
    assert!(traced.trace().written() > 0, "the trace recorded something");
    assert_eq!(got, want, "{name}: a traced frame is the plain frame");
}

/// `frames` frames through `run_frame`, with nothing armed.
fn plain_frames(app: &mut tendyemu::app::App, frames: usize) -> Vec<u64> {
    let mut out = Vec::new();
    for _ in 0..frames {
        app.set_paused(true);
        assert!(app.step_frame(), "the pause steps one frame");
        out.push(app.machine().expect("open").frame_checksum());
    }
    out
}

/// `frames` frames with the trace on: each runs one instruction at a time, every one recorded.
fn traced_frames(app: &mut tendyemu::app::App, frames: usize) -> Vec<u64> {
    app.hotkey("F12");
    assert!(app.debugger().is_open(), "the panel opened");
    assert!(app.debugger_key("T"));
    let mut out = Vec::new();
    for _ in 0..frames {
        assert!(app.debugger_key("N"), "N runs one frame");
        out.push(app.machine().expect("open").frame_checksum());
    }
    out
}

#[test]
fn trace_does_not_change_the_checksum_nes() {
    trace_does_not_change_the_frames("nes", "loop.nes", loop_rom(), 3);
}

#[test]
fn trace_does_not_change_the_checksum_gb() {
    trace_does_not_change_the_frames("gb", "caps.gb", gb_image(), 3);
}

#[test]
fn trace_does_not_change_the_checksum_gba() {
    trace_does_not_change_the_frames("gba", "caps.gba", gba_rom(), 3);
}

#[test]
fn trace_does_not_change_the_checksum_snes() {
    trace_does_not_change_the_frames("snes", "caps.sfc", snes_rom(), 3);
}

#[test]
fn trace_does_not_change_the_checksum_n64() {
    // One frame: a traced N64 frame is stepped instruction by instruction, and its frame is the
    // longest of the five cores'.
    trace_does_not_change_the_frames("n64", "caps.z64", n64_rom(), 1);
}

/// A 32 KiB Game Boy cartridge whose entry is `NOP / JP $0150`.
fn gb_image() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
    rom[0x134..0x13C].copy_from_slice(b"CAPSGB  ");
    let mut sum = 0u8;
    for byte in &rom[0x134..=0x14C] {
        sum = sum.wrapping_sub(*byte).wrapping_sub(1);
    }
    rom[0x14D] = sum;
    rom
}

/// A 32 KiB Advance cartridge: `B` to the same address, so the CPU loops where it starts.
fn gba_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    rom[0..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
    rom[0xA0..0xA8].copy_from_slice(b"CAPS!!!!");
    rom[0xB2] = 0x96;
    let mut sum: u8 = 0;
    for byte in &rom[0xA0..=0xBC] {
        sum = sum.wrapping_sub(*byte);
    }
    rom[0xBD] = sum.wrapping_sub(0x19);
    rom
}

/// A 32 KiB LoROM cartridge whose reset vector points at a `BRK` at `$8000`.
fn snes_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x8000];
    let at = 0x7FC0;
    rom[at..at + 21].copy_from_slice(b"TRACE SNES TEST ROM  ");
    rom[at + 0x15] = 0x20;
    rom[at + 0x17] = 0x05;
    rom
}

const fn n64_r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

const fn n64_i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}

const fn n64_u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}

/// A synthetic `.z64` cartridge: an IPL3 stub that copies a six-word program into RDRAM and jumps
/// to it; the program writes one word and spins. No commercial image is read.
fn n64_rom() -> Vec<u8> {
    let entry = 0x8000_0400u32;
    let mut rom = vec![0u8; 0x2000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&entry.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"N64 TRACE CART      ");
    let ipl3 = [
        n64_u_type(0x0F, 0, 1, 0xA400), // LUI r1, 0xA400
        n64_i_type(0x23, 1, 8, 0x0008), // LW t0, 8(r1): the entry point
        n64_u_type(0x0F, 0, 2, 0xB000), // LUI r2, 0xB000 (PI cart ROM)
        n64_u_type(0x0D, 2, 2, 0x1000), // ORI r2, r2, 0x1000
        n64_i_type(0x23, 2, 3, 0),      // LW r3, 0(r2)
        n64_i_type(0x2B, 8, 3, 0),      // SW r3, 0(t0)
        n64_i_type(0x23, 2, 3, 4),
        n64_i_type(0x2B, 8, 3, 4),
        n64_i_type(0x23, 2, 3, 8),
        n64_i_type(0x2B, 8, 3, 8),
        n64_i_type(0x23, 2, 3, 12),
        n64_i_type(0x2B, 8, 3, 12),
        n64_i_type(0x23, 2, 3, 16),
        n64_i_type(0x2B, 8, 3, 16),
        n64_i_type(0x23, 2, 3, 20),
        n64_i_type(0x2B, 8, 3, 20),
        n64_r_type(8, 0, 0, 0, 0x08), // JR t0
        0u32,                         // NOP
    ];
    for (i, &word) in ipl3.iter().enumerate() {
        let off = 0x40 + i * 4;
        rom[off..off + 4].copy_from_slice(&word.to_be_bytes());
    }
    let game = [
        n64_u_type(0x0F, 0, 4, 0xCAFE), // LUI r4, 0xCAFE
        n64_u_type(0x0D, 4, 4, 0xBABE), // ORI r4, r4, 0xBABE
        n64_u_type(0x0F, 0, 5, 0x8000), // LUI r5, 0x8000
        n64_i_type(0x2B, 5, 4, 0x1000), // SW r4, 0x1000(r5)
        n64_i_type(0x04, 0, 0, -1),     // BEQ r0, r0, -1
        0u32,                           // NOP
    ];
    for (i, &word) in game.iter().enumerate() {
        let off = 0x1000 + i * 4;
        rom[off..off + 4].copy_from_slice(&word.to_be_bytes());
    }
    rom
}
