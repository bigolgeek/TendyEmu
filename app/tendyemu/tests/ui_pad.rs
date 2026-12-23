//! The gamepad opens and drives the menu (UI review item 8). No real pad: every frame's buttons
//! are built here and handed to `gamepad::frame`, the step the window loop runs after a poll.

use std::fs;
use std::path::PathBuf;

use tendy_core::{Buttons, SystemKind};
use tendyemu::app::App;
use tendyemu::gamepad::{self, GamepadState};
use tendyemu::paths::Paths;

/// XInput's `wButtons` bits.
const START: u16 = 0x0010;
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

    /// An app with a built, empty 32 KiB Game Boy cartridge running.
    fn running(&self) -> App {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0x00, 0xC3, 0x50, 0x01]);
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
        let path = self.root.join("pad.gb");
        fs::write(&path, rom).expect("the scratch ROM is writable");
        let mut app = App::new(self.paths());
        app.open(&path).expect("the built cartridge opens");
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
fn pad_input_does_not_reach_the_game_from_the_menu() {
    let scratch = Scratch::new("blocked");
    let mut app = scratch.running();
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
