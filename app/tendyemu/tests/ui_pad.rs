//! The gamepad opens and drives the menu (UI review item 8). No real pad: every frame's buttons
//! are built here and handed to `gamepad::frame`, the step the window loop runs after a poll.

use std::fs;
use std::path::PathBuf;

use tendy_core::{Buttons, Capability, SystemKind};
use tendyemu::app::App;
use tendyemu::draw;
use tendyemu::gamepad::{self, GamepadState, PadAct};
use tendyemu::menu::{Item, ItemAct, Level, Module, RowAct};
use tendyemu::paths::Paths;
use tendyemu::settings::Direction;

/// XInput's `wButtons` bits.
const UP: u16 = 0x0001;
const DOWN: u16 = 0x0002;
const LEFT: u16 = 0x0004;
const RIGHT: u16 = 0x0008;
const START: u16 = 0x0010;
const LB: u16 = 0x0100;
const RB: u16 = 0x0200;
const X: u16 = 0x4000;
const Y: u16 = 0x8000;
const BACK: u16 = 0x0020;
const GUIDE: u16 = 0x0400;
const A: u16 = 0x1000;
const B: u16 = 0x2000;

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("tendyemu-pad-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }

    /// A built, empty 32 KiB Game Boy cartridge.
    fn cart(&self) -> PathBuf {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
        let path = self.root.join("pad.gb");
        fs::write(&path, rom).expect("the scratch ROM is writable");
        path
    }

    /// An app with that cartridge running.
    fn running(&self) -> App {
        let mut app = App::new(self.paths());
        app.open(&self.cart()).expect("the built cartridge opens");
        assert_eq!(app.system(), Some(SystemKind::Gb));
        app
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn pad(buttons: u16) -> GamepadState {
    GamepadState::from_xinput(buttons, 0, 0)
}

/// One window frame with player one holding `buttons`.
fn hold(app: &mut App, buttons: u16) {
    gamepad::frame(app, &[Some(pad(buttons))]);
}

/// Lets every button go, then presses `buttons`.
fn press(app: &mut App, buttons: u16) {
    hold(app, 0);
    hold(app, buttons);
}

/// One press at the menu, then what the window loop does next: drain the menu's requests.
fn tap(app: &mut App, buttons: u16) {
    press(app, buttons);
    while let Some(request) = app.take_request() {
        app.request(request);
    }
}

fn label(app: &App) -> String {
    app.menu().item().expect("the cursor is on a row").row.label
}

/// Walks down with the pad until the cursor is on a row `wanted` accepts.
fn walk_to(app: &mut App, wanted: impl Fn(&Item) -> bool) {
    for _ in 0..200 {
        if app.menu().item().is_some_and(|item| wanted(&item)) {
            return;
        }
        tap(app, DOWN);
    }
    panic!("no such row on this page");
}

fn module_row(item: &Item, module: Module, label: &str) -> bool {
    matches!(item.act, ItemAct::Module(at) if at.module == module) && item.row.label == label
}

#[test]
fn a_b_and_the_directions_are_the_menu_keys() {
    let mut at = 0.0;
    for (buttons, key) in [
        (A, "Enter"),
        (B, "Escape"),
        (UP, "Up"),
        (DOWN, "Down"),
        (LEFT, "Left"),
        (RIGHT, "Right"),
    ] {
        assert_eq!(
            gamepad::menu_acts(&pad(buttons), &pad(0), 0.0, &mut at),
            [PadAct::Key(key)]
        );
    }
    assert_eq!(gamepad::menu_acts(&pad(A), &pad(A), 0.0, &mut at), []);
}

#[test]
fn a_held_direction_repeats_after_the_delay() {
    let mut repeat_at = 0.0;
    let mut at = |time, before| gamepad::menu_acts(&pad(DOWN), &pad(before), time, &mut repeat_at);
    let down = [PadAct::Key("Down")];
    assert_eq!(at(0.0, 0), down);
    assert_eq!(at(0.49, DOWN), []);
    assert_eq!(at(0.5, DOWN), down);
    assert_eq!(at(0.52, DOWN), []);
    assert_eq!(at(0.54, DOWN), down);
}

#[test]
fn a_held_left_or_right_acts_once_per_press() {
    for (buttons, key) in [(LEFT, "Left"), (RIGHT, "Right")] {
        let mut repeat_at = 0.0;
        let mut at =
            |time, before| gamepad::menu_acts(&pad(buttons), &pad(before), time, &mut repeat_at);
        assert_eq!(at(0.0, 0), [PadAct::Key(key)]);
        assert_eq!(at(0.5, buttons), []);
        assert_eq!(at(1.5, buttons), []);
    }
}

#[test]
fn an_unfocused_window_ignores_the_pad_at_the_menu_and_the_start_screen() {
    let scratch = Scratch::new("focus");
    drop(scratch.running());
    let mut app = App::new(scratch.paths());
    hold(&mut app, 0);
    gamepad::set_focused(&mut app, false);
    press(&mut app, A);
    assert!(app.machine().is_none(), "A was for another program");
    press(&mut app, START | BACK);
    assert!(!app.menu().is_open(), "and so was the chord");
    press(&mut app, A);
    gamepad::set_focused(&mut app, true);
    hold(&mut app, A);
    assert!(app.machine().is_none(), "held from before is not a press");
    press(&mut app, A);
    assert!(app.machine().is_some());

    press(&mut app, START | BACK);
    let first = label(&app);
    gamepad::set_focused(&mut app, false);
    tap(&mut app, DOWN);
    assert_eq!(label(&app), first);
    gamepad::set_focused(&mut app, true);
    for _ in 0..3 {
        app.tick(0.25);
    }
    hold(&mut app, DOWN);
    assert_eq!(label(&app), first, "no repeat from a press made elsewhere");

    // Nor from one made here and still held as the focus goes and comes back.
    tap(&mut app, DOWN);
    let second = label(&app);
    gamepad::set_focused(&mut app, false);
    hold(&mut app, DOWN);
    gamepad::set_focused(&mut app, true);
    for _ in 0..3 {
        app.tick(0.25);
    }
    hold(&mut app, DOWN);
    assert_eq!(label(&app), second, "no repeat across a focus loss");

    // A Start held through a focus loss is not half a chord afterwards.
    press(&mut app, START);
    gamepad::set_focused(&mut app, false);
    hold(&mut app, START);
    gamepad::set_focused(&mut app, true);
    hold(&mut app, START | BACK);
    assert!(
        app.menu().is_open(),
        "Back after it does not close the menu"
    );
}

#[test]
fn an_unfocused_window_gives_the_game_nothing_from_the_pad() {
    let scratch = Scratch::new("focus-game");
    let mut app = scratch.running();
    let held = |app: &mut App| {
        let pad = GamepadState::from_xinput(A, 0, -30_000).with_triggers(255, 255);
        gamepad::frame(app, &[Some(pad)]);
    };
    hold(&mut app, 0);
    gamepad::set_focused(&mut app, false);
    held(&mut app);
    assert_eq!(app.live_pad(), Buttons::NONE, "for another program");
    gamepad::set_focused(&mut app, true);
    held(&mut app);
    assert_eq!(app.live_pad(), Buttons::NONE, "still held from there");
    press(&mut app, A);
    assert!(app.live_pad().contains(Buttons::A), "a new press");
}

#[test]
fn a_button_held_as_the_pad_appears_is_not_the_games_until_let_go() {
    let scratch = Scratch::new("appears-game");
    let mut app = scratch.running();
    let held = |app: &mut App| {
        let pad = GamepadState::from_xinput(A, 0, -30_000);
        gamepad::frame(app, &[Some(pad)]);
    };
    for when in ["the first poll", "a reconnect"] {
        held(&mut app);
        assert_eq!(app.live_pad(), Buttons::NONE, "{when}");
        held(&mut app);
        assert_eq!(app.live_pad(), Buttons::NONE, "still held, {when}");
        press(&mut app, A);
        assert!(app.live_pad().contains(Buttons::A), "a new press, {when}");
        gamepad::frame(&mut app, &[None]);
    }
}

#[test]
fn a_button_held_when_the_pad_appears_is_not_a_press() {
    let scratch = Scratch::new("appears");
    drop(scratch.running());
    let mut app = App::new(scratch.paths());
    hold(&mut app, A);
    hold(&mut app, A);
    assert!(app.machine().is_none(), "held at the first poll");
    gamepad::frame(&mut app, &[None]);
    hold(&mut app, A);
    assert!(app.machine().is_none(), "held as the pad reconnects");
    press(&mut app, A);
    assert!(app.machine().is_some(), "a new press counts");

    gamepad::frame(&mut app, &[None]);
    hold(&mut app, START | BACK);
    assert!(!app.menu().is_open(), "the chord too");
    press(&mut app, START | BACK);
    let first = label(&app);
    gamepad::frame(&mut app, &[None]);
    hold(&mut app, DOWN);
    for _ in 0..3 {
        app.tick(0.25);
    }
    hold(&mut app, DOWN);
    assert_eq!(
        label(&app),
        first,
        "a direction too, and it does not repeat"
    );
}

#[test]
fn the_stick_held_as_the_menu_closes_waits_for_the_centre() {
    let scratch = Scratch::new("stick-close");
    let mut app = scratch.running();
    let push = |app: &mut App, buttons| {
        gamepad::frame(app, &[Some(GamepadState::from_xinput(buttons, 0, -30_000))]);
    };
    hold(&mut app, 0);
    push(&mut app, 0);
    assert!(
        app.live_pad().contains(Buttons::DOWN),
        "the game reads the stick"
    );

    press(&mut app, START | BACK);
    hold(&mut app, 0);
    push(&mut app, START | BACK);
    assert!(!app.menu().is_open());
    assert!(!app.live_pad().contains(Buttons::DOWN), "the closing frame");
    push(&mut app, 0);
    assert!(!app.live_pad().contains(Buttons::DOWN), "not centred yet");
    hold(&mut app, 0);
    push(&mut app, 0);
    assert!(app.live_pad().contains(Buttons::DOWN), "a new push");

    // Closed from the keyboard or mouse, between two pad frames.
    press(&mut app, START | BACK);
    push(&mut app, 0);
    app.menu_mut().close();
    push(&mut app, 0);
    assert!(!app.live_pad().contains(Buttons::DOWN));
}

#[test]
fn changing_system_disarms_the_gamepad_reset() {
    let scratch = Scratch::new("reset-system");
    let mut app = App::new(scratch.paths());
    let files =
        [SystemKind::Gb, SystemKind::Gba].map(|system| scratch.paths().gamepad_file(system));
    for file in &files {
        fs::create_dir_all(file.parent().expect("in a folder")).expect("writable");
        fs::write(file, "B = Y\n").expect("writable");
    }
    let reset = |app: &mut App| {
        let last = gamepad::rows(app).len() - 1;
        assert!(gamepad::on_row(app, last, RowAct::Activate));
    };
    reset(&mut app);
    assert!(app.cycle_system(Direction::Right));
    reset(&mut app);
    assert!(files[1].exists(), "armed for another system: ask again");
    assert!(app.cycle_system(Direction::Left));
    reset(&mut app);
    assert!(files[0].exists(), "there and back still disarms");

    // A game changes the system without the selector.
    assert!(app.cycle_system(Direction::Right));
    reset(&mut app);
    app.open(&scratch.cart())
        .expect("the built cartridge opens");
    reset(&mut app);
    assert!(files[0].exists(), "armed for the other system");
    reset(&mut app);
    assert!(!files[0].exists(), "asked and answered for this one");
}

#[test]
fn the_left_stick_moves_past_the_dead_zone_only() {
    let mut at = 0.0;
    let stick = |x, y| GamepadState::from_xinput(0, x, y);
    let mut acts = |x, y| gamepad::menu_acts(&stick(x, y), &pad(0), 0.0, &mut at);
    assert_eq!(acts(8_000, -8_000), []);
    assert_eq!(acts(0, 30_000), [PadAct::Key("Up")]);
    assert_eq!(acts(0, -30_000), [PadAct::Key("Down")]);
    assert_eq!(acts(-30_000, 0), [PadAct::Key("Left")]);
    // A slanted push is one direction, the stronger one.
    assert_eq!(acts(30_000, -14_000), [PadAct::Key("Right")]);
    assert_eq!(acts(14_000, -30_000), [PadAct::Key("Down")]);
}

#[test]
fn a_stick_resting_on_the_dead_zones_edge_moves_the_cursor_once() {
    let scratch = Scratch::new("edge");
    let mut app = scratch.running();
    press(&mut app, START | BACK);
    let tilt = |app: &mut App, down: i16| {
        gamepad::frame(app, &[Some(GamepadState::from_xinput(0, 0, -down))]);
    };
    let first = label(&app);
    tilt(&mut app, 11_800);
    let second = label(&app);
    assert_ne!(second, first);
    for _ in 0..10 {
        tilt(&mut app, 11_100);
        tilt(&mut app, 11_800);
    }
    assert_eq!(label(&app), second, "it never left");
    tilt(&mut app, 5_000);
    tilt(&mut app, 11_800);
    assert_ne!(label(&app), second, "let go and pushed again");
}

#[test]
fn any_pad_drives_the_menu_and_the_start_screen() {
    let scratch = Scratch::new("slots");
    let mut app = scratch.running();
    let both = |app: &mut App, one, two| {
        gamepad::frame(app, &[Some(pad(one)), Some(pad(two))]);
    };
    both(&mut app, 0, 0);
    both(&mut app, 0, START | BACK);
    assert!(
        !app.menu().is_open(),
        "over a game the chord is player one's"
    );

    both(&mut app, 0, 0);
    both(&mut app, START | BACK, 0);
    assert!(app.menu().is_open());
    let first = label(&app);
    both(&mut app, 0, 0);
    both(&mut app, 0, DOWN);
    assert_ne!(label(&app), first, "pad two moves the cursor");
    both(&mut app, 0, 0);
    both(&mut app, 0, B);
    assert!(!app.menu().is_open(), "and closes the menu");

    drop(app);
    let mut app = App::new(scratch.paths());
    gamepad::frame(&mut app, &[Some(pad(0))]);
    gamepad::frame(&mut app, &[Some(pad(0)), None, Some(pad(A))]);
    assert!(app.machine().is_none(), "held as that pad appeared");
    gamepad::frame(&mut app, &[Some(pad(0)), None, Some(pad(0))]);
    gamepad::frame(&mut app, &[Some(pad(0)), None, Some(pad(A))]);
    assert!(app.machine().is_some(), "pad three opens the recent game");
}

#[test]
fn the_pad_moves_opens_and_leaves_pages_as_the_keys_do() {
    let scratch = Scratch::new("pages");
    let mut app = scratch.running();
    press(&mut app, START | BACK);
    let first = label(&app);
    tap(&mut app, DOWN);
    assert_ne!(label(&app), first);
    tap(&mut app, UP);
    assert_eq!(label(&app), first);

    walk_to(&mut app, |item| item.row.label == "Video");
    tap(&mut app, A);
    assert_eq!(app.menu().level(), Level::Video);
    walk_to(&mut app, |item| item.row.label == "Scale");
    let value = |app: &App| app.menu().item().expect("on Scale").row.value;
    let was = value(&app);
    tap(&mut app, RIGHT);
    assert_ne!(value(&app), was, "right steps the value");
    tap(&mut app, LEFT);
    assert_eq!(value(&app), was, "left steps it back");

    tap(&mut app, B);
    assert_eq!(app.menu().level(), Level::Top);
    tap(&mut app, B);
    assert!(!app.menu().is_open(), "B at the top closes the menu");
    hold(&mut app, B);
    assert!(
        !app.live_pad().contains(Buttons::B),
        "that B is not the game's"
    );
}

#[test]
fn a_direction_held_while_the_menu_opens_does_not_repeat() {
    let scratch = Scratch::new("held-open");
    let mut app = scratch.running();
    hold(&mut app, DOWN);
    hold(&mut app, DOWN | START | BACK);
    let first = label(&app);
    app.tick(0.25);
    app.tick(0.25);
    app.tick(0.25);
    hold(&mut app, DOWN);
    assert_eq!(label(&app), first);
}

#[test]
fn a_pad_that_arrives_holding_something_starts_no_repeat_and_no_chord() {
    let scratch = Scratch::new("arrives");
    let mut app = scratch.running();
    gamepad::frame(&mut app, &[]);
    app.menu_mut().toggle();
    // A tap leaves a repeat due half a second on; the pad is then gone past that.
    hold(&mut app, 0);
    tap(&mut app, DOWN);
    hold(&mut app, 0);
    gamepad::frame(&mut app, &[None]);
    for _ in 0..8 {
        app.tick(0.25);
    }
    let first = label(&app);
    hold(&mut app, DOWN);
    hold(&mut app, DOWN);
    assert_eq!(label(&app), first, "no repeat");
    app.menu_mut().close();

    // It comes back holding Start: Back straight after is no chord.
    gamepad::frame(&mut app, &[]);
    hold(&mut app, START);
    hold(&mut app, START | BACK);
    assert!(!app.menu().is_open(), "no chord");
    press(&mut app, START | BACK);
    assert!(app.menu().is_open(), "pressed anew, it is one");
}

#[test]
fn a_button_waited_for_is_captured_not_a_menu_move() {
    let scratch = Scratch::new("capture");
    let mut app = scratch.running();
    press(&mut app, START | BACK);
    walk_to(&mut app, |item| item.row.label == "Input");
    tap(&mut app, A);
    walk_to(&mut app, |item| module_row(item, Module::Gamepad, "B"));
    tap(&mut app, A);
    assert!(app.menu().capture().is_some(), "A arms the rebind");
    hold(&mut app, A);
    assert!(
        app.menu().capture().is_some(),
        "the arming A is not its answer"
    );
    let footer = draw::footer_lines(app.menu(), 320.0);
    assert!(
        footer
            .iter()
            .any(|line| line.text == "Rebind: press a key or button"),
        "the waiting hint names the pad button"
    );

    tap(&mut app, DOWN);
    assert!(app.menu().capture().is_none());
    let item = app.menu().item().expect("the cursor stayed");
    assert!(
        module_row(&item, Module::Gamepad, "B"),
        "{}",
        item.row.label
    );
    assert_eq!(item.row.value, "Down");
}

#[test]
fn a_keyboard_rebind_row_takes_no_pad_button_and_b_cancels_it() {
    let scratch = Scratch::new("key-capture");
    let mut app = scratch.running();
    press(&mut app, START | BACK);
    walk_to(&mut app, |item| item.row.label == "Input");
    tap(&mut app, A);
    walk_to(&mut app, |item| module_row(item, Module::Keys, "B"));
    let was = app.menu().item().expect("on B").row.value;
    tap(&mut app, A);
    tap(&mut app, A);
    tap(&mut app, DOWN);
    assert!(app.menu().capture().is_some(), "still waiting for a key");
    assert_eq!(app.menu().item().expect("on B").row.value, was);
    tap(&mut app, B);
    assert!(app.menu().capture().is_none());
    assert_eq!(app.menu().level(), Level::Input);
}

#[test]
fn a_opens_the_first_recent_game_from_the_start_and_refusal_screens() {
    let scratch = Scratch::new("start");
    drop(scratch.running());
    let mut app = App::new(scratch.paths());
    assert!(app.machine().is_none());
    press(&mut app, A);
    assert!(app.machine().is_some(), "A opened the recent game");
    hold(&mut app, A);
    assert!(
        !app.live_pad().contains(Buttons::A),
        "that A is not the game's"
    );

    let junk = scratch.root.join("junk.bin");
    fs::write(&junk, [0u8; 64]).expect("the scratch file is writable");
    let mut app = App::new(scratch.paths());
    assert!(app.open(&junk).is_err());
    assert!(app.refusal().is_some(), "the refusal screen is up");
    press(&mut app, A);
    assert!(app.machine().is_some(), "A opened the recent game");
}

#[test]
fn the_start_screen_names_the_pad_buttons_when_a_pad_is_connected() {
    let scratch = Scratch::new("hint");
    let mut app = App::new(scratch.paths());
    assert!(!gamepad::connected(&app));
    hold(&mut app, 0);
    assert!(gamepad::connected(&app));
    assert_eq!(draw::idle_hints(true)[1], draw::PAD_MENU_HINT);
    gamepad::frame(&mut app, &[None]);
    assert!(!gamepad::connected(&app));
}

#[test]
fn a_with_no_recent_game_does_nothing() {
    let scratch = Scratch::new("start-empty");
    let mut app = App::new(scratch.paths());
    press(&mut app, A);
    assert!(app.machine().is_none() && !app.menu().is_open());
    assert!(app.take_request().is_none());
}

fn status(app: &App) -> String {
    gamepad::rows(app)
        .into_iter()
        .find(|row| row.label == "Gamepad status")
        .expect("the status row")
        .value
}

#[test]
fn the_status_row_is_current_and_a_lost_pad_is_announced() {
    let scratch = Scratch::new("status");
    let mut app = App::new(scratch.paths());
    assert_eq!(status(&app), "none seen");
    gamepad::frame(&mut app, &[None]);
    assert!(app.notice().is_none(), "no pad was there to lose");
    hold(&mut app, 0);
    assert_eq!(status(&app), "connected");
    gamepad::frame(&mut app, &[None]);
    assert_eq!(status(&app), "disconnected");
    let notice = format!("{:?}", app.notice());
    assert!(notice.contains("Gamepad disconnected"), "{notice}");
}

#[test]
fn reset_gamepad_buttons_asks_once_then_restores_the_built_in_table() {
    let scratch = Scratch::new("reset");
    let mut app = scratch.running();
    let file = scratch.paths().gamepad_file(SystemKind::Gb);
    fs::create_dir_all(file.parent().expect("in a folder")).expect("writable");
    fs::write(&file, "B = Y\n").expect("writable");
    press(&mut app, START | BACK);
    walk_to(&mut app, |item| item.row.label == "Input");
    tap(&mut app, A);
    walk_to(&mut app, |item| {
        module_row(item, Module::Gamepad, "Reset gamepad buttons")
    });
    tap(&mut app, A);
    assert!(file.exists(), "the first press only asks");
    tap(&mut app, A);
    assert!(
        !file.exists(),
        "the second press puts the built-in table back"
    );
}

#[test]
fn start_and_back_together_open_and_close_the_menu() {
    let scratch = Scratch::new("chord");
    let mut app = scratch.running();

    hold(&mut app, START);
    assert!(!app.menu().is_open(), "Start alone belongs to the game");
    press(&mut app, BACK);
    assert!(!app.menu().is_open(), "Back alone belongs to the game");

    press(&mut app, START);
    hold(&mut app, START | BACK);
    assert!(app.menu().is_open(), "the two together open the menu");
    hold(&mut app, START | BACK);
    assert!(app.menu().is_open(), "held, they act once");
    press(&mut app, START | BACK);
    assert!(!app.menu().is_open(), "and close it again");

    press(&mut app, GUIDE);
    assert!(app.menu().is_open(), "Guide opens it too");
}

#[test]
fn the_chord_needs_both_together_and_no_face_or_shoulder_button() {
    let scratch = Scratch::new("chord-window");
    let mut app = scratch.running();
    let wait = |app: &mut App| {
        app.tick(0.25);
        app.tick(0.25);
    };
    for (first, second) in [(START, BACK), (BACK, START)] {
        press(&mut app, first);
        wait(&mut app);
        hold(&mut app, first | second);
        assert!(!app.menu().is_open(), "the second came too late");
        assert_eq!(app.live_pad(), Buttons::START.with(Buttons::SELECT));
    }

    for extra in [A, B, X, Y, LB, RB] {
        press(&mut app, START | BACK | extra);
        assert!(!app.menu().is_open(), "{extra:#06x}");
        hold(&mut app, START | BACK);
        assert!(!app.menu().is_open(), "{extra:#06x} let go first");
    }
    press(&mut app, A | B | START | BACK);
    assert_eq!(
        app.live_pad(),
        Buttons::A
            .with(Buttons::B)
            .with(Buttons::START)
            .with(Buttons::SELECT),
        "a soft reset is the game's"
    );

    press(&mut app, START);
    app.tick(0.25);
    hold(&mut app, START | BACK);
    assert!(app.menu().is_open(), "a quarter of a second apart");
    wait(&mut app);
    press(&mut app, GUIDE);
    assert!(!app.menu().is_open(), "Guide needs no partner");
}

/// R1: after a slow try, one is kept down and the other tapped again.
#[test]
fn after_a_slow_try_a_second_tap_makes_the_chord() {
    let scratch = Scratch::new("chord-retap");
    let mut app = scratch.running();
    for (kept, tapped) in [(START, BACK), (BACK, START)] {
        press(&mut app, kept);
        app.tick(0.25);
        app.tick(0.25);
        hold(&mut app, kept | tapped);
        assert!(!app.menu().is_open(), "too late");
        hold(&mut app, kept);
        app.tick(0.25);
        app.tick(0.25);
        hold(&mut app, kept | tapped);
        assert!(app.menu().is_open(), "{tapped:#06x} tapped again");
        app.menu_mut().close();
    }
}

/// R2: the chord is judged pad by pad, so another pad's buttons neither make it nor block it.
#[test]
fn a_button_held_on_a_second_pad_does_not_block_the_chord() {
    let scratch = Scratch::new("chord-pads");
    let mut app = scratch.running();
    let both = |app: &mut App, one, two| {
        gamepad::frame(app, &[Some(pad(one)), Some(pad(two))]);
    };
    press(&mut app, START | BACK);
    both(&mut app, 0, 0);
    both(&mut app, 0, A);
    both(&mut app, START | BACK, A);
    assert!(!app.menu().is_open(), "pad two holds A");

    both(&mut app, 0, 0);
    both(&mut app, START | BACK, 0);
    assert!(app.menu().is_open());
    both(&mut app, START, 0);
    both(&mut app, 0, 0);
    app.tick(0.25);
    app.tick(0.25);
    both(&mut app, 0, BACK);
    both(&mut app, START, BACK);
    assert!(app.menu().is_open(), "one half on each pad is no chord");

    // Each pad has its own clock: pad one's late half does not spoil pad two's chord.
    both(&mut app, 0, 0);
    both(&mut app, START, 0);
    app.tick(0.25);
    app.tick(0.25);
    both(&mut app, START, START | BACK);
    assert!(!app.menu().is_open(), "pad two, both at once");
}

/// R4: the only pad there is plays as player one, whichever slot it has; with several and none in
/// the first slot, one player is the lowest of them.
#[test]
fn a_lone_pad_in_another_slot_is_player_one() {
    let scratch = Scratch::new("lone");
    let mut app = scratch.running();
    let second = |app: &mut App, buttons| gamepad::frame(app, &[None, Some(pad(buttons))]);
    second(&mut app, 0);
    second(&mut app, A);
    assert!(app.live_pad().contains(Buttons::A), "the game");
    second(&mut app, 0);
    second(&mut app, START | BACK);
    assert!(app.menu().is_open(), "and the menu");
    app.menu_mut().close();

    // Two pads and none in the first slot: the lower plays, the other does not.
    let two = |app: &mut App, low, high| {
        gamepad::frame(app, &[None, None, Some(pad(low)), Some(pad(high))]);
    };
    two(&mut app, 0, 0);
    two(&mut app, 0, A);
    assert!(!app.live_pad().contains(Buttons::A), "the higher one");
    two(&mut app, 0, START | BACK);
    assert!(!app.menu().is_open(), "nor its chord");
    two(&mut app, 0, 0);
    two(&mut app, A, 0);
    assert!(app.live_pad().contains(Buttons::A), "the lower one");
    two(&mut app, 0, 0);
    two(&mut app, START | BACK, 0);
    assert!(app.menu().is_open(), "and its chord");
}

/// With four players a pad's number matters: once there has been a player one, a dropout must not
/// hand that character to player two.
#[test]
fn a_four_player_game_keeps_the_numbers_after_player_ones_pad_is_lost() {
    let scratch = Scratch::new("lone-four");
    tendyemu::config::write_value(&scratch.paths(), "nes", "four_score", "true").expect("writable");
    // A built NES cartridge: one bank that only jumps to itself.
    let mut rom = b"NES\x1a\x01\x01".to_vec();
    rom.resize(16 + 0x4000 + 0x2000, 0);
    rom[16..19].copy_from_slice(&[0x4C, 0x00, 0xC0]);
    rom[16 + 0x3FFC..16 + 0x3FFE].copy_from_slice(&[0x00, 0xC0]);
    let cart = scratch.root.join("pad.nes");
    fs::write(&cart, rom).expect("the scratch ROM is writable");
    let running = || {
        let mut app = App::new(scratch.paths());
        app.open(&cart).expect("the built cartridge opens");
        assert!(app.capabilities().has(Capability::FourPlayers));
        app
    };
    let second = |app: &mut App, buttons| gamepad::frame(app, &[None, Some(pad(buttons))]);

    let mut app = running();
    second(&mut app, 0);
    second(&mut app, A);
    assert!(
        app.live_pad().contains(Buttons::A),
        "the only pad from the start"
    );

    // Two pads and none in the first slot, four players: neither is picked.
    let mut app = running();
    let two = |app: &mut App, buttons| {
        gamepad::frame(app, &[None, Some(pad(buttons)), Some(pad(0))]);
    };
    two(&mut app, 0);
    two(&mut app, A);
    assert!(!app.live_pad().contains(Buttons::A), "not player one");
    two(&mut app, 0);
    two(&mut app, START | BACK);
    assert!(!app.menu().is_open());

    let mut app = running();
    gamepad::frame(&mut app, &[Some(pad(0)), Some(pad(0))]);
    second(&mut app, 0);
    second(&mut app, A);
    assert!(!app.live_pad().contains(Buttons::A), "still player two");
    second(&mut app, 0);
    second(&mut app, START | BACK);
    assert!(!app.menu().is_open(), "and not player one's menu");
}

/// N1: a pad that takes over as player one was not picked up for this game, so what it holds
/// waits to be let go.
#[test]
fn a_pad_that_takes_over_brings_nothing_held_into_the_game() {
    let scratch = Scratch::new("takes-over");
    let mut app = scratch.running();
    let spare = |buttons, down| Some(GamepadState::from_xinput(buttons, 0, down));
    // Both are there already; the spare starts lying on a button afterwards.
    gamepad::frame(&mut app, &[Some(pad(0)), spare(0, 0)]);
    gamepad::frame(&mut app, &[Some(pad(0)), spare(A, -30_000)]);
    assert_eq!(app.live_pad(), Buttons::NONE, "not playing");
    for when in ["as pad one drops", "still held"] {
        gamepad::frame(&mut app, &[None, spare(A, -30_000)]);
        assert_eq!(app.live_pad(), Buttons::NONE, "{when}");
    }
    gamepad::frame(&mut app, &[None, spare(0, 0)]);
    gamepad::frame(&mut app, &[None, spare(A, -30_000)]);
    assert_eq!(
        app.live_pad(),
        Buttons::A.with(Buttons::DOWN),
        "pressed anew"
    );
}

/// R4: with one player, the spare takes over when pad one is lost, in the game and at the menu.
#[test]
fn the_spare_pad_takes_over_from_pad_one_in_a_one_player_game() {
    let scratch = Scratch::new("spare");
    let mut app = scratch.running();
    gamepad::frame(&mut app, &[Some(pad(0)), Some(pad(0))]);
    let second = |app: &mut App, buttons| gamepad::frame(app, &[None, Some(pad(buttons))]);
    second(&mut app, 0);
    second(&mut app, A);
    assert!(app.live_pad().contains(Buttons::A), "the game");
    second(&mut app, 0);
    second(&mut app, START | BACK);
    assert!(app.menu().is_open(), "and the menu");
}

#[test]
fn pad_input_does_not_reach_the_game_from_the_menu() {
    let scratch = Scratch::new("blocked");
    let mut app = scratch.running();
    hold(&mut app, 0);
    hold(&mut app, A);
    assert!(
        app.live_pad().contains(Buttons::A),
        "the game reads the pad"
    );
    hold(&mut app, 0);

    press(&mut app, START | BACK);
    press(&mut app, B);
    assert!(!app.live_pad().contains(Buttons::B), "B went to the menu");

    app.menu_mut().close();
    hold(&mut app, B);
    assert!(
        !app.live_pad().contains(Buttons::B),
        "B was pressed at the menu and is still held: the game never sees it"
    );
    press(&mut app, B);
    assert!(app.live_pad().contains(Buttons::B), "a new press does");
}

#[test]
fn the_chord_that_closes_the_menu_is_not_the_games() {
    let scratch = Scratch::new("chord-close");
    let mut app = scratch.running();
    press(&mut app, START | BACK);
    press(&mut app, START | BACK);
    assert!(!app.menu().is_open());
    hold(&mut app, START | BACK);
    assert_eq!(app.live_pad(), Buttons::NONE, "still held from the menu");
    hold(&mut app, START);
    assert!(
        !app.live_pad().contains(Buttons::START),
        "Start not let go yet"
    );
    press(&mut app, START);
    assert!(app.live_pad().contains(Buttons::START));
}
