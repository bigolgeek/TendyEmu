//! The library half of the one binary: everything except the window loop and the device calls, so
//! the app's tests and the modules' unit tests run headless (DESIGN §6.1).

pub mod app;
pub mod audio;
pub mod avi;
pub mod battery;
pub mod caps;
pub mod cheats;
pub mod config;
pub mod crt;
pub mod debugger;
pub mod display;
pub mod disk;
pub mod draw;
pub mod file_pick;
pub mod firmware;
pub mod first_run;
pub mod gamepad;
pub mod gc;
pub mod nds;
pub mod games;
pub mod hardcore;
pub mod headless;
pub mod keys;
pub mod link;
pub mod loader;
pub mod menu;
pub mod movie;
pub mod msu1;
pub mod nes;
pub mod nes_log;
pub mod nsf;
pub mod paths;
pub mod ra;
pub mod ram_search;
pub mod recents;
pub mod record;
pub mod rewind;
pub mod runahead;
pub mod screenshot;
pub mod settings;
pub mod shader;
pub mod states;
pub mod status_bar;
pub mod switch;
pub mod thumb;
pub mod timing;
pub mod tools;
pub mod trace;
pub mod unpack;

// Declared but not used yet: tendy-spc arrives with the cores' sound coprocessor (§6.1, owned by
// a later issue).
use tendy_spc as _;
