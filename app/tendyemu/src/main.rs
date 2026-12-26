//! The windowed binary: one window for every core (DESIGN §6.1, §7.2).
//!
//! `tendyemu <file>` opens the file, and with no argument the window waits with the drawer's Open
//! ROM row. The command line is read before the window exists, so `--help`, `--version`, a refused
//! flag and a headless sweep never flash one (issue #84). The loop passes the frame time to
//! `App::tick`, performs what the drawer asked for and paints; everything that can be decided
//! without a window lives in the library half.

use std::ffi::OsString;
use std::path::PathBuf;

use macroquad::prelude::*;
use tendy_core::Capability;
use tendyemu::app::App;
use tendyemu::display::{self, Follower, Picture};
use tendyemu::draw;
use tendyemu::file_pick;
use tendyemu::headless::{self, Command};
use tendyemu::menu;

fn window_conf(vsync: i32) -> Conf {
    Conf {
        window_title: "TendyEmu".to_string(),
        window_width: 960,
        window_height: 720,
        high_dpi: true,
        window_resizable: true,
        // #150: the driver is told the swap interval once, before the first frame. The setting is
        // read by `main` before the window exists, so a change lands on the next start.
        platform: macroquad::miniquad::conf::Platform {
            swap_interval: Some(vsync),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn main() {
    // The whole line is the library's to read (issue #84), so `--help`, a refused flag and a
    // sweep exit before the window exists. The file is still the one argument the line names —
    // `args_os().nth(1)` when it comes first, as it did when the window read one argument.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = match headless::parse(&args) {
        Ok(command) => command,
        Err(why) => {
            eprintln!("tendyemu: {why}");
            eprintln!("{}", headless::USAGE);
            std::process::exit(2);
        }
    };
    if command.version {
        println!("{}", headless::version());
        return;
    }
    if command.help {
        print!("{}", headless::HELP);
        return;
    }
    if command.headless {
        std::process::exit(headless::cli(&args));
    }
    macroquad::Window::from_config(
        window_conf(tendyemu::display::swap_interval(
            &tendyemu::config::load(&tendyemu::paths::Paths::default()).config,
        )),
        run(command),
    );
}

/// N2: macroquad passes a lost or regained focus only to an input subscriber, as the window being
/// minimised or restored (miniquad raises those on focus changes on Windows and X11).
struct Focus(bool);

impl macroquad::miniquad::EventHandler for Focus {
    fn update(&mut self) {}
    fn draw(&mut self) {}
    fn window_minimized_event(&mut self) {
        self.0 = false;
    }
    fn window_restored_event(&mut self) {
        self.0 = true;
    }
}

async fn run(command: Command) {
    // The window is drawn with OpenGL: a GameCube disc must not start OpenGL on this thread too,
    // or nothing is drawn from then on. Before anything that can open a disc.
    tendy_gc::leave_gl_to_the_window();
    let mut app = App::with_default_paths();
    let events = macroquad::input::utils::register_input_subscriber();
    let mut focus = Focus(true);
    file_pick::set_interactive(true);
    if let Err(why) = command.apply(&mut app) {
        app.show_notice(why, true);
    }
    if let Some(path) = &command.path
        && let Err(why) = app.open_song(path, command.song.unwrap_or(0) as u8)
    {
        app.show_notice(why, true);
    }

    let mut texture: Option<Texture2D> = None;
    let mut picture_size = (0u16, 0u16);
    // The last filtered picture, for the LCD filter's ghost setting.
    let mut ghost: Vec<u8> = Vec::new();
    // #50: the CRT material, loaded once; `None` means the driver refused it or it is not on.
    let mut crt_material: Option<tendyemu::shader::CrtMaterial> = None;
    let mut crt_refused = false;
    let mut follower = Follower::new();
    // The window is created windowed; the first pass asks the display for its mode, so a
    // remembered `fullscreen = true` (or `--fullscreen`) really starts fullscreen.
    let mut window_mode = display::WindowMode::default();
    // Closing the window must reach the code after the loop, where the battery is written.
    // Without this the process ends first and the save is lost.
    prevent_quit();

    loop {
        if is_quit_requested() || app.quit_requested() {
            break;
        }
        macroquad::input::utils::repeat_all_miniquad_input(&mut focus, events);
        tendyemu::gamepad::set_focused(&mut app, focus.0);
        handle_keys(&mut app);
        // #273: a file dropped on the window opens like one picked from the Open ROM... button.
        for path in dropped_paths(get_dropped_files()) {
            if let Err(why) = app.open(&path) {
                app.show_notice(why, true);
            }
        }
        while let Some(request) = app.take_request() {
            app.request(request);
        }

        let ran = app.tick(get_frame_time() as f64);
        while let Some(request) = app.take_request() {
            app.request(request);
        }
        // #92: Auto keeps the picture of a late tick — but only the redraw: the emulated frames
        // above ran, and their sound was mixed. Reading it after the tick sees this tick's choice.
        let redraw = app.frameskip().draw_due(ran);

        let win_w = screen_width();
        let win_h = screen_height();
        let options = display::options(&app);
        // #50: the CRT pass's parameters are read before the frame is borrowed, and the notice a
        // refused shader raises is shown after the borrow has ended.
        let crt = tendyemu::crt::options(&app);
        let mut crt_refused_now = false;
        // The display mode owns the size while fullscreen is on. On the way out the window gets
        // back the size it had; if the picture changed meanwhile, `follower` sizes it instead.
        if let Some((full, before)) = window_mode.change(options.fullscreen, (win_w, win_h)) {
            set_fullscreen(full);
            if let Some((w, h)) = before {
                request_new_screen_size(w, h);
            }
        }
        clear_background(draw::BG);

        // A disc coming out of an archive has the window to itself until it is done or cancelled.
        if let Some(line) = app.unpack_line() {
            draw::paint_unpack(&line, win_w, win_h);
            next_frame().await;
            continue;
        }

        // #109: where the drawn picture landed, so the pointer can aim at its pixels.
        let mut aim_rect = None;
        // 05 §6.2: and, on the DS, the pen: the composed picture's rect and its own pixel size.
        let mut touch_rect = None;
        if let Some((frame, aim)) = app.present_frame() {
            let native = Picture::from_frame((frame.width, frame.height));
            // #91: a filter draws the picture through a buffer of its own, one filter cell to a
            // whole number of window pixels; with no filter the frame goes up as the core made it.
            let fitted = display::fit_scale(native, &options, win_w, win_h, screen_dpi_scale());
            let cells = display::filter_scale(native, fitted, options.filter);
            let drawn;
            let rgba: &[u8] = if cells > 1 {
                drawn = display::filtered(
                    frame.rgba,
                    frame.width,
                    frame.height,
                    options.filter,
                    cells,
                    Some(&ghost),
                );
                if options.filter == display::LcdFilter::GridGhost {
                    ghost.clone_from(&drawn);
                } else {
                    ghost.clear();
                }
                &drawn
            } else {
                ghost.clear();
                frame.rgba
            };
            let width = (frame.width * cells) as u16;
            let height = (frame.height * cells) as u16;
            // #50: the CRT pass is presentation. The GPU shader draws the texture; when the driver
            // refuses it the CPU reference pass writes the buffer instead, and the notice says so
            // once. Neither path is ever read back by a capture.
            let mut crt_buffer: Option<Vec<u8>> = None;
            if crt.enabled {
                if crt_material.is_none() && !crt_refused {
                    match tendyemu::shader::CrtMaterial::load() {
                        Ok(made) => crt_material = Some(made),
                        Err(_) => {
                            crt_refused = true;
                            crt_refused_now = true;
                        }
                    }
                }
                if crt_material.is_none() {
                    crt_buffer =
                        tendyemu::crt::presented(rgba, u32::from(width), u32::from(height), &crt);
                }
            }
            let rgba = crt_buffer.as_deref().unwrap_or(rgba);
            if picture_size != (width, height) || texture.is_none() {
                let made = Texture2D::from_rgba8(width, height, rgba);
                made.set_filter(FilterMode::Nearest);
                texture = Some(made);
                picture_size = (width, height);
            } else if redraw && let Some(texture) = &texture {
                texture.update_from_bytes(u32::from(width), u32::from(height), rgba);
            }
            // The picture's size is the machine's, never a constant: a Super Game Boy border or
            // a core that changes shape mid-game resizes the window by the same rule (#18). While
            // fullscreen the display mode owns the size.
            let picture = Picture::from_frame((u32::from(width), u32::from(height)));
            if !options.fullscreen
                && let Some((w, h)) = follower.follow(Some(native), options)
            {
                request_new_screen_size(w as f32, h as f32);
            }
            if let Some(texture) = &texture {
                let rect =
                    display::display_rect(picture, &options, win_w, win_h, screen_dpi_scale());
                if crt.enabled
                    && let Some(material) = &crt_material
                {
                    material.draw(texture, rect, &crt, (u32::from(width), u32::from(height)));
                } else {
                    draw::blit(texture, rect);
                }
                // #113: the drawer's debug views sit on the picture, in its own pixels.
                let size = (frame.width, frame.height);
                draw::paint_tools(&app, size, rect);
                // #48: the shared debugger panel, over the picture's right side.
                if let Some(snapshot) = app.debug_snapshot() {
                    draw::paint_debugger(&snapshot, rect);
                }
                // #115: `aim` is the machine's own picture, which a pack only magnifies, so the
                // pointer still aims at the Zapper's pixels.
                aim_rect = Some((rect, aim.0, aim.1));
                // 05 §6.2: the DS's pen reads the composed picture, not the core's stacked one.
                touch_rect = Some((rect, size.0, size.1));
            }
            // #117: a tune has no picture of its own, so its title screen paints over the frame.
            if let Some(lines) = tendyemu::nsf::screen_lines(&app) {
                draw::paint_nsf(&lines, win_w, win_h);
            }
        } else {
            texture = None;
            picture_size = (0, 0);
            follower.follow(None, options);
            match app.refusal() {
                Some(why) => draw::paint_error(why, win_w, win_h),
                None => draw::paint_idle(
                    win_w,
                    win_h,
                    "Open a game to start",
                    &draw::idle_recents(&app),
                    tendyemu::gamepad::connected(&app),
                ),
            }
        }

        // #50: the shader is loaded once; a driver that refused it gets the CPU fallback and this
        // one notice, never a retry per frame.
        if crt_refused_now {
            app.show_notice(tendyemu::shader::UNAVAILABLE, false);
        }

        // #109: the pointer aims the Zapper at the picture pixel under it and drives a paddle's
        // knob.
        if !app.menu().is_open()
            && let Some((rect, width, height)) = aim_rect
        {
            let (mx, my) = mouse_position();
            if let Some((px, py)) = aim_pixel(
                mx,
                my,
                rect,
                (width, height),
                (options.crop_side, options.crop_top),
            ) {
                tendyemu::nes::aim(px, py, is_mouse_button_down(MouseButton::Left));
            }
        }

        // 05 §6.2: the pointer is the DS's pen, down while the left button is held. A point over the
        // upper panel, a top-only layout and an open drawer all mean the pen is up, so letting go
        // is heard as a release.
        if let Some((rect, width, height)) = touch_rect
            && app.capabilities().has(Capability::Touchscreen)
        {
            let point = if app.menu().is_open() || !is_mouse_button_down(MouseButton::Left) {
                None
            } else {
                let (mx, my) = mouse_position();
                display::touch_at(options.ds_layout, mx, my, rect, (width, height))
            };
            if let Some(machine) = app.machine_mut() {
                machine.set_touch(point);
            }
        }

        if let Some(banner) = app.pause_banner() {
            draw::paint_pause(&banner, win_w, win_h);
        }

        if options.bar {
            draw::paint_bar(&app.bar(), win_w, win_h);
        } else {
            // A notice is the only sign of a failed save, load or recording, so it paints even
            // with the bar off (#130).
            draw::paint_notice(&app.bar(), win_w, win_h);
        }

        if app.menu().is_open() {
            let dw = menu::drawer_width(win_w);
            let entries = app.menu().entries();
            let layout = menu::layout(dw, win_h, &entries, app.menu().first());
            let title = app.cart_title();
            draw::paint_drawer(&title, app.menu(), &entries, &layout, win_h);
            draw::paint_state_thumb(&app, &entries, &layout, win_h, options.bar);
        }

        // #52: the achievements list and an unlock popup sit above the drawer and the bar.
        if let Some(panel) = app.achievements_panel() {
            draw::paint_achievements(&panel, win_w, win_h);
        }
        if let Some(text) = app.ra_popup_text() {
            draw::paint_unlock(text, win_w, win_h);
        }

        next_frame().await;
    }

    app.write_battery();
}

/// The paths a set of dropped files hands over, in order (#273). An entry with no path (a drop
/// that only carries bytes) is skipped, since a file is opened by its path.
fn dropped_paths(files: Vec<DroppedFile>) -> Vec<PathBuf> {
    files.into_iter().filter_map(|file| file.path).collect()
}

/// The picture pixel the pointer at (`mx`, `my`) aims at (#109): the drawn rect covers the
/// machine's own picture — magnified by a pack or a filter, never resized by either — and the crop
/// rows hidden inside it put the aim back on the PPU's coordinates. `None` beside the picture or on
/// a rect with no area.
fn aim_pixel(
    mx: f32,
    my: f32,
    rect: (f32, f32, f32, f32),
    size: (u32, u32),
    crop: (u32, u32),
) -> Option<(u8, u8)> {
    let (x, y, w, h) = rect;
    if w <= 0.0 || h <= 0.0 || mx < x || mx >= x + w || my < y || my >= y + h {
        return None;
    }
    let px = (crop.0 as f32 + (mx - x) / w * size.0 as f32).floor();
    let py = (crop.1 as f32 + (my - y) / h * size.1 as f32).floor();
    Some((px.clamp(0.0, 255.0) as u8, py.clamp(0.0, 239.0) as u8))
}

/// The drawer's navigation keys, the session keys, and opening the drawer itself.
fn handle_keys(app: &mut App) {
    // Alt+Enter is fullscreen on every screen, and that Enter means nothing else.
    let alt = is_key_down(KeyCode::LeftAlt) || is_key_down(KeyCode::RightAlt);
    let (pressed, down) = (is_key_pressed(KeyCode::Enter), is_key_down(KeyCode::Enter));
    if app.fullscreen_chord(alt, pressed, down) {
        return;
    }
    // While a disc unpacks, Esc cancels it and every other key waits.
    if app.unpack_line().is_some() {
        if is_key_pressed(KeyCode::Escape) {
            app.cancel_unpack();
        }
        return;
    }
    if app.menu().is_open() {
        // #274: the list box's real height tells the menu how far PageUp/PageDown move and when
        // to scroll the cursor into view.
        app.menu_mut()
            .fit(menu::drawer_width(screen_width()), screen_height());
        let mut consumed = false;
        for (code, name) in [
            (KeyCode::Up, "Up"),
            (KeyCode::Down, "Down"),
            (KeyCode::PageUp, "PageUp"),
            (KeyCode::PageDown, "PageDown"),
            (KeyCode::Home, "Home"),
            (KeyCode::End, "End"),
            (KeyCode::Left, "Left"),
            (KeyCode::Right, "Right"),
            (KeyCode::Enter, "Enter"),
            (KeyCode::KpEnter, "Enter"),
            (KeyCode::Escape, "Escape"),
            // #276: the "/" filter's keys. Outside typing they mean nothing to the drawer, so
            // `menu::key` answers false and they fall through untouched.
            (KeyCode::Slash, "/"),
            (KeyCode::Space, "Space"),
            (KeyCode::Backspace, "Backspace"),
            (KeyCode::A, "a"),
            (KeyCode::B, "b"),
            (KeyCode::C, "c"),
            (KeyCode::D, "d"),
            (KeyCode::E, "e"),
            (KeyCode::F, "f"),
            (KeyCode::G, "g"),
            (KeyCode::H, "h"),
            (KeyCode::I, "i"),
            (KeyCode::J, "j"),
            (KeyCode::K, "k"),
            (KeyCode::L, "l"),
            (KeyCode::M, "m"),
            (KeyCode::N, "n"),
            (KeyCode::O, "o"),
            (KeyCode::P, "p"),
            (KeyCode::Q, "q"),
            (KeyCode::R, "r"),
            (KeyCode::S, "s"),
            (KeyCode::T, "t"),
            (KeyCode::U, "u"),
            (KeyCode::V, "v"),
            (KeyCode::W, "w"),
            (KeyCode::X, "x"),
            (KeyCode::Y, "y"),
            (KeyCode::Z, "z"),
            (KeyCode::Key0, "0"),
            (KeyCode::Key1, "1"),
            (KeyCode::Key2, "2"),
            (KeyCode::Key3, "3"),
            (KeyCode::Key4, "4"),
            (KeyCode::Key5, "5"),
            (KeyCode::Key6, "6"),
            (KeyCode::Key7, "7"),
            (KeyCode::Key8, "8"),
            (KeyCode::Key9, "9"),
            (KeyCode::F11, "F11"),
        ] {
            if is_key_pressed(code) {
                consumed |= menu::key(app.menu_mut(), name);
            }
        }
        if consumed {
            app.refresh();
        }
        // #90: the drawer follows the pointer. The layout is asked for once, so hover, the wheel
        // and a click all land on the same rows the painter is about to draw.
        let dw = menu::drawer_width(screen_width());
        let (mx, my) = mouse_position();
        let entries = app.menu().entries();
        let layout = menu::layout(dw, screen_height(), &entries, app.menu().first());
        app.menu_mut().hover(menu::hit(&layout, mx, my));
        let (_, wheel) = mouse_wheel();
        if wheel != 0.0 {
            app.menu_mut().wheel(wheel < 0.0);
            app.refresh();
        }
        if is_mouse_button_pressed(MouseButton::Left) {
            match menu::hit(&layout, mx, my) {
                Some(index) => {
                    menu::click(app.menu_mut(), index, mx);
                }
                // A click beside the panel goes back one level, and at the top closes the drawer.
                None if mx > dw => {
                    app.menu_mut().back();
                }
                None => {}
            }
            app.refresh();
        }
        // A right click is always "back one level", wherever it lands (#90).
        if is_mouse_button_pressed(MouseButton::Right) {
            app.menu_mut().back();
            app.refresh();
        }
        app.set_held_buttons(Vec::new());
        return;
    }

    // #273: the idle window and the refusal screen draw an "Open ROM..." button; a left click on
    // it asks for the ROM dialog, as Enter does on both. The idle window's recent games are
    // clickable too; every other click does nothing.
    if is_mouse_button_pressed(MouseButton::Left) {
        let (mx, my) = mouse_position();
        draw::screen_click(app, mx, my, screen_width(), screen_height());
    }

    // The keypad's Enter counts as Enter on the two screens with no game.
    let enter = is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::KpEnter);

    // The start screen: Enter opens a game, as on the refusal screen. The frame ends there, so a
    // refused file's screen does not take the same press and ask again, and a game just opened
    // never gets it.
    if app.refusal().is_none() && app.machine().is_none() && enter {
        app.refusal_key("Enter");
        app.set_held_buttons(Vec::new());
        return;
    }

    // The refusal screen: Enter opens a ROM and Esc goes back to the idle window (#273, which
    // changed #118); F11 opens the drawer as it does everywhere else. Both keys live on
    // `App::refusal_key`, so they hold without a window.
    if app.refusal().is_some() && app.machine().is_none() {
        if enter {
            app.refusal_key("Enter");
        }
        if is_key_pressed(KeyCode::Escape) {
            app.refusal_key("Escape");
        }
        if is_key_pressed(KeyCode::F11) {
            app.hotkey("F11");
        }
        app.set_held_buttons(Vec::new());
        return;
    }

    // #48: while the debugger panel is open it owns the keyboard. Every key it knows goes to it —
    // the pad and the window's own hotkeys wait until it is shut — and F12 closes it.
    if app.debugger().is_open() {
        for (code, name) in [
            (KeyCode::Tab, "Tab"),
            (KeyCode::Space, "Space"),
            (KeyCode::N, "N"),
            (KeyCode::B, "B"),
            (KeyCode::D, "D"),
            (KeyCode::Up, "Up"),
            (KeyCode::Down, "Down"),
            (KeyCode::Left, "Left"),
            (KeyCode::Right, "Right"),
            (KeyCode::PageUp, "PageUp"),
            (KeyCode::PageDown, "PageDown"),
            (KeyCode::G, "G"),
            (KeyCode::S, "S"),
            (KeyCode::T, "T"),
            (KeyCode::U, "U"),
            (KeyCode::L, "L"),
            (KeyCode::Backspace, "Backspace"),
            (KeyCode::Enter, "Enter"),
            (KeyCode::KpEnter, "Enter"),
            (KeyCode::Escape, "Escape"),
            (KeyCode::A, "A"),
            (KeyCode::C, "C"),
            (KeyCode::E, "E"),
            (KeyCode::F, "F"),
            (KeyCode::Key0, "0"),
            (KeyCode::Key1, "1"),
            (KeyCode::Key2, "2"),
            (KeyCode::Key3, "3"),
            (KeyCode::Key4, "4"),
            (KeyCode::Key5, "5"),
            (KeyCode::Key6, "6"),
            (KeyCode::Key7, "7"),
            (KeyCode::Key8, "8"),
            (KeyCode::Key9, "9"),
        ] {
            if is_key_pressed(code) {
                app.debugger_key(name);
            }
        }
        if is_key_pressed(KeyCode::F12) {
            app.debug_toggle();
        }
        app.set_held_buttons(Vec::new());
        return;
    }

    // #52: the achievements list owns Escape and D while it is open; every other key falls
    // through to the pad and the window, so a player can keep playing with it up.
    if app.achievements_open() && (is_key_pressed(KeyCode::Escape) || is_key_pressed(KeyCode::D)) {
        app.close_achievements();
        // The closing press belongs to the panel alone: Escape must not also open the drawer on
        // the same frame, and D must not reopen the list it just closed. D is not a pad button in
        // any built-in layout, so a player's `A` no longer closes it by accident either.
        app.set_held_buttons(Vec::new());
        return;
    }

    // A game button keeps its key (#74), so a bound Escape neither opens the drawer nor is taken
    // away from the player; the same guard covers F1 below. M moved to the hotkey list in #81.
    if is_key_pressed(KeyCode::Escape) && !tendyemu::keys::claimed(app, "Escape") {
        app.menu_mut().open();
        app.refresh();
    }
    for (code, name) in [
        (KeyCode::P, "P"),
        (KeyCode::M, "M"),
        (KeyCode::R, "R"),
        (KeyCode::F1, "F1"),
        (KeyCode::F6, "F6"),
        (KeyCode::F9, "F9"),
        (KeyCode::GraveAccent, "GraveAccent"),
        (KeyCode::F11, "F11"),
        (KeyCode::F2, "F2"),
        (KeyCode::LeftBracket, "LeftBracket"),
        (KeyCode::RightBracket, "RightBracket"),
        (KeyCode::F3, "F3"),
        (KeyCode::F10, "F10"),
        (KeyCode::F12, "F12"),
        // #117: a tune's song keys. `App::hotkey` takes them only while an NSF is open.
        (KeyCode::Up, "Up"),
        (KeyCode::Down, "Down"),
        (KeyCode::F5, "F5"),
        (KeyCode::F7, "F7"),
        // #110: the session history's scrub bar.
        (KeyCode::H, "H"),
        // #110: Enter resumes from the frame the scrub bar shows; `App::hotkey` guards it.
        (KeyCode::Enter, "Enter"),
        // #52: the achievements list.
        (KeyCode::D, "D"),
        (KeyCode::PageUp, "PageUp"),
        (KeyCode::PageDown, "PageDown"),
        (KeyCode::Home, "Home"),
        (KeyCode::End, "End"),
    ] {
        if is_key_pressed(code) {
            app.hotkey(name);
        }
    }
    app.set_fast_forward(is_key_down(KeyCode::Tab) && !tendyemu::keys::claimed(app, "Tab"));
    app.set_rewinding(tendyemu::rewind::held(app));
    let held = tendyemu::keys::held_names(app);
    app.set_held_buttons(held);
}

#[cfg(test)]
mod tests {
    use super::{aim_pixel, dropped_paths};
    use macroquad::prelude::DroppedFile;
    use std::path::PathBuf;

    /// The window cannot be driven in a test, so this checks that the call is made: without it a
    /// GameCube disc takes the window's GL context away and the window stops drawing.
    #[test]
    fn the_window_keeps_gl_to_itself() {
        assert!(
            include_str!("main.rs")
                .lines()
                .any(|line| line.trim() == "tendy_gc::leave_gl_to_the_window();")
        );
    }

    /// A drop hands over the files' paths in order, and skips an entry with no path (#273).
    #[test]
    fn a_dropped_file_hands_over_its_path() {
        let files = vec![
            DroppedFile {
                path: None,
                bytes: None,
            },
            DroppedFile {
                path: Some(PathBuf::from("a.gb")),
                bytes: None,
            },
            DroppedFile {
                path: Some(PathBuf::from("b.sfc")),
                bytes: None,
            },
        ];
        assert_eq!(
            dropped_paths(files),
            vec![PathBuf::from("a.gb"), PathBuf::from("b.sfc")]
        );
        assert!(dropped_paths(Vec::new()).is_empty());
    }

    /// A pack draws the 1x picture at 2x inside the same rect: the pointer at a quarter of the
    /// drawn width aims at the 1x picture's quarter, not at the composed picture's (#115).
    #[test]
    fn a_magnified_rect_aims_at_the_1x_pixels() {
        let rect = (0.0, 0.0, 512.0, 480.0);
        assert_eq!(
            aim_pixel(128.0, 120.0, rect, (256, 240), (0, 0)),
            Some((64, 60))
        );
        assert_eq!(
            aim_pixel(384.0, 240.0, rect, (256, 240), (0, 0)),
            Some((192, 120))
        );
    }

    /// The crop hides rows inside the machine's picture, so the aim carries its offset.
    #[test]
    fn the_crop_offset_is_inside_the_machines_frame() {
        let rect = (10.0, 20.0, 200.0, 200.0);
        assert_eq!(aim_pixel(10.0, 20.0, rect, (64, 64), (8, 4)), Some((8, 4)));
        assert_eq!(
            aim_pixel(209.0, 219.0, rect, (64, 64), (8, 4)),
            Some((71, 67))
        );
    }

    /// Beside the picture, and on a rect with no area, there is no pixel to aim at.
    #[test]
    fn a_pointer_off_the_picture_aims_at_nothing() {
        let rect = (0.0, 0.0, 512.0, 480.0);
        assert_eq!(aim_pixel(512.0, 240.0, rect, (256, 240), (0, 0)), None);
        assert_eq!(aim_pixel(0.0, -1.0, rect, (256, 240), (0, 0)), None);
        assert_eq!(
            aim_pixel(0.0, 0.0, (0.0, 0.0, 0.0, 0.0), (256, 240), (0, 0)),
            None
        );
    }
}
