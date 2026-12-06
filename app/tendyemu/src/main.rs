//! The windowed binary: one window for every core (DESIGN §6.1, §7.2).
//!
//! `tendyemu <file>` opens the file, and with no argument the window waits with the drawer's Open
//! ROM row. The command line is read before the window exists, so `--help`, `--version`, a refused
//! flag and a headless sweep never flash one (issue #84). The loop passes the frame time to
//! `App::tick`, performs what the drawer asked for and paints; everything that can be decided
//! without a window lives in the library half.

use std::ffi::OsString;

use macroquad::prelude::*;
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

async fn run(command: Command) {
    let mut app = App::with_default_paths();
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
    let mut follower = Follower::new();
    // The window is created windowed; the first pass asks the display for its mode, so a
    // remembered `fullscreen = true` (or `--fullscreen`) really starts fullscreen.
    let mut fullscreen = false;

    loop {
        if is_quit_requested() || app.quit_requested() {
            break;
        }
        handle_keys(&mut app);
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
        if options.fullscreen != fullscreen {
            set_fullscreen(options.fullscreen);
            fullscreen = options.fullscreen;
            // The display mode owns the size while fullscreen is on; on the way out the picture
            // sizes the window again, as the NES front end does.
            if !fullscreen {
                follower = Follower::new();
            }
        }
        clear_background(draw::BG);

        // #109: where the drawn picture landed, so the pointer can aim at its pixels.
        let mut aim_rect = None;
        if let Some(frame) = app.present_frame() {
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
                draw::blit(texture, rect);
                // #113: the drawer's debug views sit on the picture, in its own pixels.
                let size = (frame.width, frame.height);
                draw::paint_tools(&app, size, rect);
                aim_rect = Some((rect, size.0, size.1));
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
                None => draw::paint_idle(win_w, win_h, "Open a ROM to start"),
            }
        }

        // #109: the pointer aims the Zapper at the picture pixel under it and drives a paddle's
        // knob. The picture is drawn through the crop, so the crop offset puts the aim back on the
        // PPU's own 256x240 coordinates.
        if !app.menu().is_open()
            && let Some(((x, y, w, h), width, height)) = aim_rect
            && w > 0.0
            && h > 0.0
        {
            let (mx, my) = mouse_position();
            if mx >= x && mx < x + w && my >= y && my < y + h {
                let px = (options.crop_side as f32 + (mx - x) / w * width as f32)
                    .floor()
                    .clamp(0.0, 255.0) as u8;
                let py = (options.crop_top as f32 + (my - y) / h * height as f32)
                    .floor()
                    .clamp(0.0, 239.0) as u8;
                tendyemu::nes::aim(px, py, is_mouse_button_down(MouseButton::Left));
            }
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

        next_frame().await;
    }

    app.write_battery();
}

/// The drawer's navigation keys, the session keys, and opening the drawer itself.
fn handle_keys(app: &mut App) {
    if app.menu().is_open() {
        let mut consumed = false;
        for (code, name) in [
            (KeyCode::Up, "Up"),
            (KeyCode::Down, "Down"),
            (KeyCode::Left, "Left"),
            (KeyCode::Right, "Right"),
            (KeyCode::Enter, "Enter"),
            (KeyCode::KpEnter, "Enter"),
            (KeyCode::Escape, "Escape"),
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

    // The refusal screen: Enter opens a ROM, Esc quits the app (#118). Both answers live on
    // `App::refusal_key`, so they hold without a window.
    if app.refusal().is_some() && app.machine().is_none() {
        for (code, name) in [(KeyCode::Enter, "Enter"), (KeyCode::Escape, "Escape")] {
            if is_key_pressed(code) {
                app.refusal_key(name);
            }
        }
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
        // #117: a tune's song keys. `App::hotkey` takes them only while an NSF is open.
        (KeyCode::Up, "Up"),
        (KeyCode::Down, "Down"),
        (KeyCode::F5, "F5"),
        (KeyCode::F7, "F7"),
        // #110: the session history's scrub bar.
        (KeyCode::H, "H"),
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
