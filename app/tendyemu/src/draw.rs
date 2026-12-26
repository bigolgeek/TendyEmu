//! Painting the window (DESIGN §6.1, §7.2): the picture, the status bar, the drawer, the refusal
//! screen. Together with `main.rs` this is the only place macroquad is named.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::SystemTime;

use macroquad::prelude::*;

use crate::app::App;
use crate::menu::{self, Entry, Layout, Menu, RowKind, Slot};
use crate::states;
use crate::status_bar::{self, BarState};
use crate::thumb;

/// The window's background.
pub const BG: Color = Color::new(0.055, 0.06, 0.075, 1.0);
/// The drawer's panel and the bar.
pub const PANEL: Color = Color::new(0.10, 0.11, 0.14, 1.0);
/// Ordinary text.
pub const TEXT: Color = Color::new(0.90, 0.92, 0.95, 1.0);
/// Headings, values, hints. Bright enough that a value on the hover fill reads 5.07:1 (#274).
pub const DIM: Color = Color::new(0.56, 0.60, 0.66, 1.0);
/// The selected row's fill.
pub const FILL: Color = Color::new(0.17, 0.21, 0.29, 1.0);
/// The pointer's row, while it is not the selected one (#90).
pub const HOVER: Color = Color::new(0.13, 0.16, 0.22, 1.0);
/// A value that can be changed.
pub const ACCENT: Color = Color::new(0.45, 0.66, 0.96, 1.0);
/// A refusal.
pub const ERROR: Color = Color::new(0.96, 0.45, 0.45, 1.0);

/// Character width at 16 px, for the fit checks that do not want to measure.
pub const CHAR_W_AT_16: f32 = 7.0;
/// A refusal line is wrapped to this many characters, as the GB front end does.
pub const ERROR_LINE_CHARS: usize = 40;

/// The one sentence for the menu key, used by the idle hint, the notices and the README (#273).
pub const MENU_KEY_HINT: &str = "Press Esc for the menu";
/// The idle window's second hint: a file dropped on the window opens (#273).
pub const DROP_HINT: &str = "or drop a file on this window";
/// The refusal screen's hint line: how to get back, open another file or reach the drawer (#273).
pub const REFUSAL_HINT: &str = "Esc goes back  Enter opens a game  F11 opens the menu";
/// The "Open game..." button's label (#273).
pub const OPEN_ROM_LABEL: &str = "Open game...";
/// The button's width and height in pixels (#273).
pub const OPEN_BUTTON_W: f32 = 176.0;
pub const OPEN_BUTTON_H: f32 = 40.0;
/// One refusal line's height on the refusal screen.
const ERROR_LINE_H: f32 = 22.0;
/// The description's first line's baseline inside the drawer's footer (#274).
pub const FOOTER_DESC_Y: f32 = 13.0;
/// The description's second line's baseline (#274).
pub const FOOTER_DESC2_Y: f32 = 26.0;
/// The first hint line's baseline, shared with the right-aligned row count.
pub const FOOTER_HINT_Y: f32 = 39.0;
/// The second hint line's baseline.
pub const FOOTER_HINT2_Y: f32 = 52.0;
/// The gap between a row's value and its right-aligned hotkey (#274). Wide enough for the right
/// chevron drawn at `value_limit + 6.0` (about 9 px at 16 px) to clear the hotkey column.
const HOTKEY_GAP: f32 = 22.0;

/// How wide `text` is at `size`, in pixels.
pub fn text_width(text: &str, size: f32) -> f32 {
    measure_text(text, None, size as u16, 1.0).width
}

/// The widest a row's value may be: half the row. `keep` is the label width of a file row, whose
/// value is a file name: there the name is cut further so the label stays whole.
fn value_room(dw: f32, hotkey_w: f32, keep: Option<f32>) -> f32 {
    let half = (dw - menu::ITEM_X - hotkey_w) / 2.0;
    let room = keep.map_or(half, |label_w| {
        half.min(dw - menu::ITEM_X - 2.0 * menu::ROW_INSET - hotkey_w - label_w)
    });
    // Never below a few letters of the value.
    room.max(40.0)
}

/// `text` cut to `max_w` with an ellipsis: the drawer never runs a value into the window edge.
pub fn fit_with_ellipsis(text: &str, max_w: f32, size: f32) -> String {
    if text_width(text, size) <= max_w {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push_str("...");
        if text_width(&candidate, size) <= max_w {
            return candidate;
        }
    }
    String::new()
}

/// Draws the picture where `display::display_rect` put it.
pub fn blit(texture: &Texture2D, rect: (f32, f32, f32, f32)) {
    let (x, y, w, h) = rect;
    draw_texture_ex(
        texture,
        x,
        y,
        WHITE,
        DrawTextureParams {
            dest_size: Some(vec2(w, h)),
            ..Default::default()
        },
    );
}

/// The menu line of the start screen while a pad is connected.
pub const PAD_MENU_HINT: &str = "Press Esc, or Start+Back on the pad, for the menu";

/// The idle window's two hint lines under its button: how to drop a file, then how to reach the
/// menu, with the pad's buttons when a `pad` is connected.
pub fn idle_hints(pad: bool) -> [&'static str; 2] {
    let menu = if pad { PAD_MENU_HINT } else { MENU_KEY_HINT };
    [DROP_HINT, menu]
}

/// The idle window's playing keys, as the built-in layouts have them (NES Select is right Shift).
pub const PLAY_HINTS: [&str; 2] = [
    "Arrows move, Z and X are the A and B buttons",
    "Enter is Start, Backspace is Select (NES: right Shift), P pauses",
];

/// The idle window's recent games: up to three whose files are still there, newest first, each
/// with its place in the recents list.
pub fn idle_recents(app: &App) -> Vec<(usize, String)> {
    app.recents()
        .iter()
        .enumerate()
        .filter(|(_, recent)| !recent.gone)
        .take(3)
        .map(|(index, recent)| (index, menu::recent_label(recent)))
        .collect()
}

/// Where the idle window paints its `n`th recent game, under the button and the hints.
pub fn recent_rect(n: usize, win_w: f32, win_h: f32) -> (f32, f32, f32, f32) {
    let button = idle_button(win_w, win_h);
    let w = 360.0f32.min((win_w - 16.0).max(0.0));
    let y = button.1 + button.3 + 106.0 + n as f32 * 18.0;
    ((win_w - w) / 2.0, y, w, 18.0)
}

/// The button's rect `(x, y, w, h)` at `top`, centred on the window and narrowed to fit a tiny
/// window (#273).
fn open_button_at(win_w: f32, win_h: f32, top: f32) -> (f32, f32, f32, f32) {
    let w = OPEN_BUTTON_W.min((win_w - 16.0).max(0.0));
    let y = top.min((win_h - OPEN_BUTTON_H - 8.0).max(8.0));
    (((win_w - w) / 2.0).max(8.0), y, w, OPEN_BUTTON_H)
}

/// Where the idle window paints its "Open ROM..." button: under the message (#273).
pub fn idle_button(win_w: f32, win_h: f32) -> (f32, f32, f32, f32) {
    open_button_at(win_w, win_h, win_h / 2.0 - 24.0)
}

/// The refusal screen's text, in the player's words and wrapped. The painter and the button under
/// it both measure this, so they agree.
fn error_lines(message: &str) -> Vec<String> {
    menu::wrap_desc(&crate::app::plain_words(message), ERROR_LINE_CHARS)
}

/// Where the refusal screen paints its "Open ROM..." button: under the message and the hint (#273).
pub fn refusal_button(win_w: f32, win_h: f32, message: &str) -> (f32, f32, f32, f32) {
    let lines = error_lines(message).len() as f32;
    let top = ((win_h - lines * ERROR_LINE_H) / 2.0).max(8.0);
    open_button_at(win_w, win_h, top + lines * ERROR_LINE_H + 44.0)
}

/// Whether the pointer at `(mx, my)` is on the button at `rect` (#273).
pub fn on_button(rect: (f32, f32, f32, f32), mx: f32, my: f32) -> bool {
    let (x, y, w, h) = rect;
    w > 0.0 && h > 0.0 && mx >= x && mx < x + w && my >= y && my < y + h
}

/// Paints the "Open ROM..." button at `rect` (#273).
fn paint_open_button(rect: (f32, f32, f32, f32)) {
    let (x, y, w, h) = rect;
    draw_rectangle(x, y, w, h, FILL);
    draw_rectangle_lines(x, y, w, h, 1.0, ACCENT);
    let size = 16.0;
    let width = text_width(OPEN_ROM_LABEL, size);
    draw_text(
        OPEN_ROM_LABEL,
        x + ((w - width) / 2.0).max(4.0),
        y + (h + size) / 2.0 - 2.0,
        size,
        TEXT,
    );
}

/// A click at `(mx, my)` on the idle window or the refusal screen: the "Open ROM..." button asks
/// for the ROM dialog (#273), an idle window's recent game reopens it, and any other point does
/// nothing. Returns whether the click was taken. The drawer owns its own clicks, so an open drawer
/// or a running game answers `false`.
pub fn screen_click(app: &mut App, mx: f32, my: f32, win_w: f32, win_h: f32) -> bool {
    if app.machine().is_some() || app.menu().is_open() {
        return false;
    }
    let rect = match app.refusal() {
        Some(why) => refusal_button(win_w, win_h, why),
        None => idle_button(win_w, win_h),
    };
    if on_button(rect, mx, my) {
        let _ = app.request(menu::Request::OpenRom);
        return true;
    }
    if app.refusal().is_some() {
        return false;
    }
    let hit = idle_recents(app)
        .into_iter()
        .enumerate()
        .find(|(row, _)| on_button(recent_rect(*row, win_w, win_h), mx, my));
    let Some((_, (index, _))) = hit else {
        return false;
    };
    let _ = app.request(menu::Request::OpenRecent(index));
    true
}

/// The player's pause, said large over the middle of the picture; smaller in a narrow window.
pub fn paint_pause(text: &str, win_w: f32, win_h: f32) {
    let size = if text_width(text, 28.0) + 24.0 <= win_w {
        28.0
    } else {
        14.0
    };
    let w = text_width(text, size) + 24.0;
    let h = size + 20.0;
    let (x, y) = ((win_w - w) / 2.0, (win_h - h) / 2.0);
    draw_rectangle(x, y, w, h, Color::new(0.04, 0.05, 0.08, 0.90));
    draw_text(text, x + 12.0, y + h / 2.0 + size * 0.3, size, TEXT);
}

/// The start screen while a disc comes out of an archive: what is being unpacked, how far it is,
/// and the way out. The percentage has its own line, so a long archive name cannot cut it off.
pub fn paint_unpack(line: &str, win_w: f32, win_h: f32) {
    let (what, percent) = line.rsplit_once(' ').unwrap_or((line, ""));
    let rows = [
        (what, 20.0, TEXT),
        (percent, 20.0, ACCENT),
        ("Esc cancels", 14.0, DIM),
    ];
    let mut baseline = win_h / 2.0 - 20.0;
    for (text, size, colour) in rows {
        let text = fit_with_ellipsis(text, win_w - 16.0, size);
        let x = ((win_w - text_width(&text, size)) / 2.0).max(8.0);
        draw_text(&text, x, baseline, size, colour);
        baseline += 28.0;
    }
}

/// What the window shows before a game opens: the message, the "Open ROM..." button, the hints
/// under it (#273), the playing keys and the recent games.
pub fn paint_idle(win_w: f32, win_h: f32, message: &str, recents: &[(usize, String)], pad: bool) {
    let size = 20.0;
    let width = text_width(message, size);
    draw_text(
        message,
        ((win_w - width) / 2.0).max(8.0),
        win_h / 2.0 - 52.0,
        size,
        DIM,
    );
    let rect = idle_button(win_w, win_h);
    paint_open_button(rect);
    let mut baseline = rect.1 + rect.3 + 24.0;
    for hint in idle_hints(pad) {
        let width = text_width(hint, 14.0);
        draw_text(hint, ((win_w - width) / 2.0).max(8.0), baseline, 14.0, DIM);
        baseline += 20.0;
    }
    // Centred lines, cut to the window.
    let line = |text: &str, baseline: f32, colour: Color| {
        let text = fit_with_ellipsis(text, win_w - 16.0, 14.0);
        let x = ((win_w - text_width(&text, 14.0)) / 2.0).max(8.0);
        draw_text(&text, x, baseline, 14.0, colour);
    };
    let bottom = rect.1 + rect.3;
    line(PLAY_HINTS[0], bottom + 68.0, DIM);
    line(PLAY_HINTS[1], bottom + 84.0, DIM);
    if !recents.is_empty() {
        let heading = if pad {
            "Recent games (click, or pad A for the first)"
        } else {
            "Recent games (click to open)"
        };
        line(heading, bottom + 102.0, TEXT);
    }
    for (row, (_, label)) in recents.iter().enumerate() {
        let (_, y, w, _) = recent_rect(row, win_w, win_h);
        line(&fit_with_ellipsis(label, w, 14.0), y + 13.0, ACCENT);
    }
}

/// The NSF title screen (#117): the tune's title, artist, copyright and song line, centred over the
/// empty picture on a panel, so the text reads on any background.
pub fn paint_nsf(lines: &[String; 4], win_w: f32, win_h: f32) {
    let sizes = [26.0, 16.0, 14.0, 16.0];
    let colors = [TEXT, DIM, DIM, ACCENT];
    let widest = lines
        .iter()
        .zip(sizes)
        .map(|(line, size)| text_width(line, size))
        .fold(0.0f32, f32::max);
    let pad = 18.0;
    let line_h = sizes[0] * 1.6;
    let panel_w = (widest + 2.0 * pad).min(win_w - 16.0);
    let panel_h = line_h + 3.0 * 24.0 + 2.0 * pad;
    let panel_x = ((win_w - panel_w) / 2.0).max(8.0);
    let panel_y = ((win_h - panel_h) / 2.0).max(8.0);
    draw_rectangle(panel_x, panel_y, panel_w, panel_h, PANEL);
    let mut y = panel_y + pad + sizes[0];
    for ((line, size), colour) in lines.iter().zip(sizes).zip(colors) {
        let width = text_width(line, size);
        draw_text(
            line,
            panel_x + ((panel_w - width) / 2.0).max(pad * 0.5),
            y,
            size,
            colour,
        );
        y += if size == sizes[0] {
            line_h - sizes[0] + 8.0
        } else {
            24.0
        };
    }
}

/// The achievements list (#52): the panel's title and its already-formatted lines, centred over
/// the picture on a panel of its own.
pub fn paint_achievements(panel: &crate::ra::ui::Panel, win_w: f32, win_h: f32) {
    const SIZE: f32 = 14.0;
    const LINE: f32 = 19.0;
    const TITLE: f32 = 18.0;
    let pad = 16.0;
    let widest = panel
        .lines
        .iter()
        .map(|line| text_width(line, SIZE))
        .fold(text_width(&panel.title, TITLE), f32::max);
    let panel_w = (widest + 2.0 * pad).min(win_w - 32.0).max(240.0);
    let body = panel.lines.len() as f32 * LINE;
    let panel_h = (body + TITLE + 3.0 * pad).min(win_h - 32.0);
    let x = ((win_w - panel_w) / 2.0).max(16.0);
    let y = ((win_h - panel_h) / 2.0).max(16.0);
    draw_rectangle(x, y, panel_w, panel_h, Color::new(0.04, 0.05, 0.08, 0.96));
    draw_text(&panel.title, x + pad, y + pad + TITLE, TITLE, ACCENT);
    let mut at = y + pad + TITLE + pad + SIZE;
    for line in &panel.lines {
        if at + LINE > y + panel_h {
            break;
        }
        let text = fit_with_ellipsis(line, panel_w - 2.0 * pad, SIZE);
        draw_text(&text, x + pad, at, SIZE, TEXT);
        at += LINE;
    }
}

/// The unlock popup (#52): one line in a chip near the top of the picture.
pub fn paint_unlock(text: &str, win_w: f32, win_h: f32) {
    const SIZE: f32 = 18.0;
    let width = text_width(text, SIZE);
    let pad = 16.0;
    let w = (width + 2.0 * pad).min(win_w - 32.0);
    let x = (win_w - w) / 2.0;
    let y = (win_h * 0.12).max(24.0);
    draw_rectangle(x, y, w, SIZE + 2.0 * pad, PANEL);
    draw_text(
        fit_with_ellipsis(text, w - 2.0 * pad, SIZE),
        x + pad,
        y + pad + SIZE * 0.8,
        SIZE,
        ACCENT,
    );
}

/// The status bar: the left-hand words, then the notice in the right-hand slot.
pub fn paint_bar(state: &BarState, win_w: f32, win_h: f32) {
    let top = win_h - status_bar::BAR_H;
    let notice = state.notice.as_deref().map(crate::app::plain_words);
    draw_rectangle(0.0, top, win_w, status_bar::BAR_H, PANEL);
    draw_line(0.0, top, win_w, top, 1.0, DIM);

    let size = 13.0;
    let notice_w = notice.as_ref().map_or(0.0, |notice| {
        text_width(notice, size) + status_bar::WORD_GAP
    });
    let words = status_bar::status_words(state);
    let width = (win_w - 2.0 * status_bar::PAD - notice_w).max(0.0);
    let (words, dropped) = status_bar::fitted(&words, width, CHAR_W_AT_16);
    let mut x = status_bar::PAD;
    let baseline = top + (status_bar::BAR_H + size) / 2.0 - 2.0;
    for word in &words {
        draw_text(&word.text, x, baseline, size, word_color(state, &word.kind));
        x += text_width(&word.text, size) + status_bar::SEP_W;
    }
    if dropped > 0 {
        draw_text(format!("+{dropped}"), x, baseline, size, DIM);
    }
    if let Some(notice) = &notice {
        let width = text_width(notice, size);
        let x = (win_w - width - status_bar::PAD).max(0.0);
        draw_text(
            notice,
            x,
            baseline,
            size,
            if state.notice_error { ERROR } else { TEXT },
        );
    }
}

fn word_color(state: &BarState, kind: &status_bar::WordKind) -> Color {
    match kind {
        status_bar::WordKind::Title => DIM,
        status_bar::WordKind::Word => TEXT,
        status_bar::WordKind::Notice => TEXT,
        status_bar::WordKind::Stat => {
            if state.held {
                DIM
            } else {
                ACCENT
            }
        }
    }
}

/// The notice overlay's text size, the same as the bar's.
pub const NOTICE_SIZE: f32 = 13.0;
/// The inset between a bar-less notice's text and its chip.
pub const NOTICE_PAD: f32 = 6.0;

/// The baseline a bar-less notice's text sits on: its chip's text line, `status_bar::PAD` clear
/// of the window's bottom edge (#130).
pub fn notice_baseline(win_h: f32) -> f32 {
    win_h - 2.0 * NOTICE_PAD - 2.0
}

/// The chip a bar-less notice paints behind its text: `text_w` wide plus [`NOTICE_PAD`], held
/// `status_bar::PAD` clear of the window's right and bottom edges. A window too narrow for the
/// text clamps the chip to its left edge and lets the words run off the right, the same rule the
/// bar's notice slot follows: an error is never hidden to fit.
pub fn notice_chip(text_w: f32, win_w: f32, win_h: f32) -> (f32, f32, f32, f32) {
    let w = text_w + 2.0 * NOTICE_PAD;
    let h = NOTICE_SIZE + 2.0 * NOTICE_PAD;
    (
        (win_w - w - status_bar::PAD).max(0.0),
        (win_h - h - status_bar::PAD).max(0.0),
        w,
        h,
    )
}

/// The notice a bar-less window paints, with its error flag: `None` when there is nothing to
/// show. The bar-off path's state, separate from the drawing calls so a test can read it.
pub fn notice_overlay(state: &BarState) -> Option<(&str, bool)> {
    state
        .notice
        .as_deref()
        .map(|text| (text, state.notice_error))
}

/// A notice when the status bar is off: the chip in the bar's right-hand corner, so a failed
/// save, load, screenshot, recording or settings write is still on screen (issue #130). With the
/// bar on the notice is part of it; [`paint_bar`] draws it there.
pub fn paint_notice(state: &BarState, win_w: f32, win_h: f32) {
    let Some((notice, error)) = notice_overlay(state) else {
        return;
    };
    let notice = &crate::app::plain_words(notice);
    let text_w = text_width(notice, NOTICE_SIZE);
    let (x, y, w, h) = notice_chip(text_w, win_w, win_h);
    draw_rectangle(x, y, w, h, PANEL);
    draw_rectangle_lines(x, y, w, h, 1.0, FILL);
    draw_text(
        notice,
        x + NOTICE_PAD,
        notice_baseline(win_h),
        NOTICE_SIZE,
        if error { ERROR } else { TEXT },
    );
}

/// One line of the drawer's header: its text, the baseline it sits on, and its size.
#[derive(Clone, Debug, PartialEq)]
pub struct HeaderLine {
    pub text: String,
    pub baseline: f32,
    pub size: f32,
}

impl HeaderLine {
    /// The band the line's glyphs occupy, as `(top, bottom)`: no glyph rises above its size.
    pub fn extent(&self) -> (f32, f32) {
        (self.baseline - self.size, self.baseline)
    }
}

/// The drawer's header: the parent line, then the page's own title (#125).
///
/// The two once shared one band, so on the top page the game's file name was drawn over
/// `Main menu`. Each now has a baseline of its own inside `menu::HEADER_H`.
pub fn header_lines(level: menu::Level, title: &str) -> [HeaderLine; 2] {
    [
        HeaderLine {
            text: menu::parent_line(level, title).to_string(),
            baseline: 17.0,
            size: 12.0,
        },
        HeaderLine {
            text: level.title().to_string(),
            baseline: menu::HEADER_H - 6.0,
            size: 16.0,
        },
    ]
}

/// The drawer: the dimmed window, the panel, the header, the rows, the footer.
pub fn paint_drawer(title: &str, menu: &Menu, entries: &[Entry], layout: &Layout, win_h: f32) {
    let win_w = screen_width();
    draw_rectangle(0.0, 0.0, win_w, win_h, Color::new(0.0, 0.0, 0.0, 0.45));
    draw_rectangle(0.0, 0.0, layout.dw, win_h, PANEL);
    draw_line(layout.dw, 0.0, layout.dw, win_h, 1.0, FILL);

    // Header: where the page is, then its name, one line each (#125).
    for (index, line) in header_lines(menu.level(), title).iter().enumerate() {
        let text = fit_with_ellipsis(&line.text, layout.dw - 2.0 * menu::ROW_X, line.size);
        draw_text(
            &text,
            menu::ROW_X,
            line.baseline,
            line.size,
            if index == 0 { DIM } else { TEXT },
        );
    }
    draw_line(0.0, menu::HEADER_H, layout.dw, menu::HEADER_H, 1.0, FILL);

    for slot in &layout.slots {
        let Some(entry) = entries.get(slot.index) else {
            continue;
        };
        let baseline = slot.y + slot.h * 0.72;
        match entry {
            Entry::Gap => {}
            Entry::Heading(text) => {
                draw_text(text, menu::ROW_X, baseline, 11.0, DIM);
            }
            Entry::Item(item) => {
                let selected = slot.index == menu.cursor();
                if selected {
                    draw_rectangle(
                        menu::ROW_FILL_X,
                        slot.y + 1.0,
                        (layout.dw - menu::ROW_FILL_INSET).max(0.0),
                        slot.h - 2.0,
                        FILL,
                    );
                    draw_rectangle(menu::ROW_FILL_X, slot.y + 1.0, 2.0, slot.h - 2.0, ACCENT);
                } else if menu.hovered() == Some(slot.index) {
                    // #90: the pointer's row lights up under the cursor, one shade under the
                    // selected fill so the two can never be mistaken for each other.
                    draw_rectangle(
                        menu::ROW_FILL_X,
                        slot.y + 1.0,
                        (layout.dw - menu::ROW_FILL_INSET).max(0.0),
                        slot.h - 2.0,
                        HOVER,
                    );
                }
                let colour = if item.enabled { TEXT } else { DIM };
                let hotkey = row_hotkey(&item.row);
                let hotkey_w = hotkey.map_or(0.0, |key| text_width(key, layout.size) + HOTKEY_GAP);
                // The value gets at most half the row, so a long one cannot push the label out.
                let value_room = value_room(
                    layout.dw,
                    hotkey_w,
                    matches!(item.row.kind, RowKind::Pick)
                        .then(|| text_width(&item.row.label, layout.size)),
                );
                let value_w = if item.row.value.is_empty() {
                    0.0
                } else {
                    text_width(&item.row.value, layout.size).min(value_room) + menu::ROW_INSET
                };
                let label_w = layout.dw - menu::ITEM_X - menu::ROW_INSET - value_w - hotkey_w;
                let label = fit_with_ellipsis(&item.row.label, label_w.max(10.0), layout.size);
                draw_text(&label, menu::ITEM_X, baseline, layout.size, colour);
                let value_limit = layout.dw - menu::ROW_INSET - hotkey_w;
                let value_colour = if selected && item.enabled {
                    value_color(true)
                } else {
                    DIM
                };
                if !item.row.value.is_empty() {
                    let value = fit_with_ellipsis(&item.row.value, value_room, layout.size);
                    let x = value_limit - text_width(&value, layout.size);
                    draw_text(&value, x, baseline, layout.size, value_colour);
                }
                if let Some(key) = hotkey {
                    let x = layout.dw - menu::ROW_INSET - text_width(key, layout.size);
                    draw_text(key, x, baseline, layout.size, value_colour);
                }
                if slot.arrows && selected {
                    draw_text("<", menu::ROW_FILL_X + 5.0, baseline, layout.size, ACCENT);
                    // The System row's value already ends in ">".
                    if !item.row.value.ends_with('>') {
                        draw_text(">", value_limit + 6.0, baseline, layout.size, ACCENT);
                    }
                }
                if let RowKind::Pick = item.row.kind {
                    draw_text(
                        "...",
                        menu::ITEM_X + label_w.max(10.0),
                        baseline,
                        layout.size,
                        DIM,
                    );
                }
            }
        }
    }

    // The scrollbar is drawn over the list's right margin, only when the page scrolls (#274).
    if let Some((x, y, w, h)) = scroll_thumb(layout, entries.len(), menu.first()) {
        let top = layout.list_top + 2.0;
        let track = (layout.list_bottom - layout.list_top - 4.0).max(0.0);
        draw_rectangle(x, top, w, track, FILL);
        draw_rectangle(x, y, w, h, DIM);
    }

    // Footer: the selected row's description, both key hints and the row count (#273).
    let footer_top = win_h - menu::FOOTER_H;
    draw_line(0.0, footer_top, layout.dw, footer_top, 1.0, FILL);
    for line in footer_lines(menu, layout.dw) {
        let x = if line.right {
            layout.dw - menu::ROW_INSET - text_width(&line.text, line.size)
        } else {
            menu::ROW_X
        };
        draw_text(&line.text, x, footer_top + line.offset, line.size, DIM);
    }
}

/// The scrollbar's width and its gap from the drawer's right edge (#274).
const SCROLLBAR_W: f32 = 3.0;
const SCROLLBAR_GAP: f32 = 8.0;

/// One line of the drawer's footer: its text, its baseline from the footer's top edge, and
/// whether it is right-aligned against the drawer's right inset.
#[derive(Clone, Debug, PartialEq)]
pub struct FooterLine {
    pub text: String,
    pub offset: f32,
    pub right: bool,
    pub size: f32,
}

/// The drawer's footer: the selected row's description on up to two lines (#274), both key
/// hints and the row count (#273). Both hints are always drawn, so every page says how to go
/// back or close the drawer.
pub fn footer_lines(menu: &Menu, dw: f32) -> Vec<FooterLine> {
    let mut lines = Vec::new();
    let desc = menu.item().map(|item| item.row.desc).unwrap_or("");
    let wrapped = menu::wrap_desc(desc, menu::desc_chars(dw));
    for (text, offset) in wrapped.iter().take(2).zip([FOOTER_DESC_Y, FOOTER_DESC2_Y]) {
        lines.push(FooterLine {
            text: text.clone(),
            offset,
            right: false,
            size: 12.0,
        });
    }
    let hints = match menu.capture() {
        Some(at) if at.module == menu::Module::Gamepad => menu::PAD_CAPTURE_HINTS,
        capture => menu::hints(menu.level(), capture.is_some()),
    };
    for (hint, offset) in [(hints[0], FOOTER_HINT_Y), (hints[1], FOOTER_HINT2_Y)] {
        lines.push(FooterLine {
            text: hint.to_string(),
            offset,
            right: false,
            size: 12.0,
        });
    }
    let count = menu.count_label();
    if !count.is_empty() {
        lines.push(FooterLine {
            text: count,
            offset: FOOTER_HINT_Y,
            right: true,
            size: 12.0,
        });
    }
    // #276: the "/" filter shows in the footer while it is typed or switching rows, drawn on the
    // second hint line's right side so it never covers a hint.
    if menu.typing() || !menu.filter().is_empty() {
        lines.push(FooterLine {
            text: fit_with_ellipsis(
                &format!("/{}", menu.filter()),
                (dw - 2.0 * menu::ROW_X - 150.0).max(40.0),
                11.0,
            ),
            offset: FOOTER_HINT2_Y,
            right: true,
            size: 11.0,
        });
    }
    lines
}

/// The colour a row's value is drawn in: selected values use `TEXT` over `FILL` (10.1:1, above
/// WCAG AA), not the dim grey (#274).
pub fn value_color(selected: bool) -> Color {
    if selected { TEXT } else { DIM }
}

/// The key text drawn on the right of a row, when the row names one (#274).
pub fn row_hotkey(row: &menu::Row) -> Option<&str> {
    (!row.hotkey.is_empty()).then_some(row.hotkey)
}

/// The relative luminance of a colour, for a WCAG contrast check.
fn luminance(colour: Color) -> f32 {
    let channel = |value: f32| {
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(colour.r) + 0.7152 * channel(colour.g) + 0.0722 * channel(colour.b)
}

/// The contrast ratio between two opaque colours: 1.0 for the same colour, 21.0 for black on
/// white (#274).
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The slim scrollbar thumb `(x, y, w, h)` for a page longer than its list box, or `None` when
/// every entry fits (#274).
pub fn scroll_thumb(layout: &Layout, entries: usize, first: usize) -> Option<(f32, f32, f32, f32)> {
    let visible = layout.slots.len();
    if visible == 0 || entries <= visible {
        return None;
    }
    let track_top = layout.list_top + 2.0;
    let track_h = (layout.list_bottom - layout.list_top - 4.0).max(0.0);
    if track_h <= 0.0 {
        return None;
    }
    let thumb_h = (track_h * visible as f32 / entries as f32).clamp(12.0, track_h);
    let max_first = entries - visible;
    let at = if max_first == 0 {
        0.0
    } else {
        first.min(max_first) as f32 / max_first as f32 * (track_h - thumb_h)
    };
    Some((
        layout.dw - SCROLLBAR_GAP - SCROLLBAR_W,
        track_top + at,
        SCROLLBAR_W,
        thumb_h,
    ))
}

/// The refusal screen: the whole message, wrapped, the hint line and the "Open ROM..." button.
pub fn paint_error(message: &str, win_w: f32, win_h: f32) {
    draw_rectangle(0.0, 0.0, win_w, win_h, BG);
    let lines = error_lines(message);
    let size = 16.0;
    let line_h = ERROR_LINE_H;
    let top = (win_h - lines.len() as f32 * line_h) / 2.0;
    for (index, line) in lines.iter().enumerate() {
        let width = text_width(line, size);
        draw_text(
            line,
            ((win_w - width) / 2.0).max(8.0),
            top + index as f32 * line_h,
            size,
            ERROR,
        );
    }
    let hint = REFUSAL_HINT;
    let width = text_width(hint, 13.0);
    draw_text(
        hint,
        ((win_w - width) / 2.0).max(8.0),
        top + lines.len() as f32 * line_h + 24.0,
        13.0,
        DIM,
    );
    paint_open_button(refusal_button(win_w, win_h, message));
}

/// The selected slot's saved picture, beside the drawer's State rows (#76). Nothing to draw
/// without a saved slot.
pub fn paint_state_thumb(app: &App, entries: &[Entry], layout: &Layout, win_h: f32, bar: bool) {
    let anchor = layout.slots.iter().find(|slot| {
        matches!(
            entries.get(slot.index),
            Some(Entry::Item(item))
                if matches!(item.row.label.as_str(), "State slot" | "Save state")
        )
    });
    let (Some(anchor), Some(texture)) = (anchor, thumb_texture(app)) else {
        return;
    };
    let size = (texture.width() as u32, texture.height() as u32);
    let Some((x, y, w, h)) = thumb_rect(layout, anchor, size, screen_width(), win_h, bar) else {
        return;
    };
    draw_rectangle(x - 1.0, y - 1.0, w + 2.0, h + 2.0, FILL);
    draw_texture_ex(
        &texture,
        x,
        y,
        WHITE,
        DrawTextureParams {
            dest_size: Some(vec2(w, h)),
            ..Default::default()
        },
    );
}

/// How much of its own size a saved picture is drawn at beside the drawer.
const THUMB_SCALE: f32 = 0.5;
/// The gap between the drawer's edge and the picture, and around the picture in the strip.
const THUMB_MARGIN: f32 = 8.0;

/// Where a saved picture lands: centred on `slot` in the strip beside the drawer, or `None` when
/// the strip or the window is too small for it.
pub(crate) fn thumb_rect(
    layout: &Layout,
    slot: &Slot,
    size: (u32, u32),
    win_w: f32,
    win_h: f32,
    bar: bool,
) -> Option<(f32, f32, f32, f32)> {
    let (w, h) = (size.0 as f32 * THUMB_SCALE, size.1 as f32 * THUMB_SCALE);
    let room = win_h - if bar { status_bar::BAR_H } else { 0.0 };
    if w <= 0.0 || h <= 0.0 || w + 2.0 * THUMB_MARGIN > win_w - layout.dw {
        return None;
    }
    if room - h - 2.0 * THUMB_MARGIN < 0.0 {
        return None;
    }
    let x = layout.dw + THUMB_MARGIN;
    let y = (slot.y + (slot.h - h) / 2.0).clamp(THUMB_MARGIN, room - h - THUMB_MARGIN);
    Some((x, y, w, h))
}

/// The NES debug views (#113): the panels the drawer's TOOLS group turned on, painted over the
/// picture. The values come from `tools`, which reads the core's public viewer functions; this
/// function only puts them on screen.
///
/// The two text panels sit at the picture's top left in a chip of their own so they read on any
/// background, and the two image panels stack up from its bottom left at the picture's scale,
/// capped at 2x so a large window does not bury the game.
pub fn paint_tools(app: &App, picture: (u32, u32), rect: (f32, f32, f32, f32)) {
    use crate::tools::{self, Tool};

    let (x0, y0, w, h) = rect;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let scale = (w / picture.0.max(1) as f32).clamp(1.0, 2.0);
    let mut top = y0 + 4.0;
    for tool in [Tool::Input, Tool::Apu] {
        if !tool.on(app) {
            continue;
        }
        let lines = tools::text(app, tool);
        if lines.is_empty() {
            continue;
        }
        let widest = lines
            .iter()
            .map(|line| text_width(line, TOOL_SIZE))
            .fold(0.0f32, f32::max);
        let chip_h = lines.len() as f32 * TOOL_LINE + 6.0;
        draw_rectangle(
            x0 + 4.0,
            top,
            widest + 10.0,
            chip_h,
            Color::new(0.05, 0.06, 0.08, 0.75),
        );
        let mut baseline = top + TOOL_SIZE + 2.0;
        for line in &lines {
            draw_text(line, x0 + 8.0, baseline, TOOL_SIZE, TEXT);
            baseline += TOOL_LINE;
        }
        top += chip_h + 4.0;
    }
    // The image panels stack up from the picture's bottom edge, so the text stays on top.
    let mut bottom = y0 + h;
    for tool in [Tool::Pattern, Tool::Palette] {
        if !tool.on(app) {
            continue;
        }
        let Some(image) = tools::image(app, tool) else {
            continue;
        };
        let (view_w, view_h) = (image.width as f32 * scale, image.height as f32 * scale);
        bottom -= view_h + 6.0;
        let texture = view_texture(tool, &image);
        draw_texture_ex(
            &texture,
            x0 + 6.0,
            bottom,
            WHITE,
            DrawTextureParams {
                dest_size: Some(vec2(view_w, view_h)),
                ..Default::default()
            },
        );
    }
}

/// The shared debugger panel (#48): the open views' lines over the picture's right 62 %, the same
/// panel rectangle the Game Boy front end used. Lines are already formatted by
/// [`crate::debugger::snapshot`]; this only draws them.
pub fn paint_debugger(snapshot: &crate::debugger::Snapshot, picture: (f32, f32, f32, f32)) {
    const SIZE: f32 = 13.0;
    const LINE: f32 = 15.0;
    let (px, py, pw, ph) = picture;
    if pw <= 0.0 || ph <= 0.0 {
        return;
    }
    let w = (pw * 0.62).max(240.0).min(pw);
    let x = px + pw - w;
    draw_rectangle(x, py, w, ph, Color::new(0.04, 0.05, 0.08, 0.94));
    let mut y = py + 8.0;
    draw_text(&snapshot.title, x + 8.0, y, SIZE, ACCENT);
    let aw = text_width(&snapshot.address, SIZE);
    draw_text(&snapshot.address, x + w - 8.0 - aw, y, SIZE, TEXT);
    y += LINE;
    if let Some(message) = &snapshot.message {
        let line = fit_with_ellipsis(message, w - 16.0, SIZE);
        draw_text(&line, x + 8.0, y, SIZE, DIM);
        y += LINE;
    }
    draw_line(x + 8.0, y, x + w - 8.0, y, 1.0, FILL);
    y += 6.0;
    for line in &snapshot.lines {
        if y + LINE > py + ph {
            break;
        }
        let line = fit_with_ellipsis(line, w - 16.0, SIZE);
        draw_text(&line, x + 8.0, y, SIZE, TEXT);
        y += LINE;
    }
}

/// The text chip's size and spacing.
const TOOL_SIZE: f32 = 13.0;
const TOOL_LINE: f32 = 16.0;

struct CachedView {
    tool: u8,
    stamp: u64,
    texture: Texture2D,
}

thread_local! {
    static VIEWS: RefCell<Vec<CachedView>> = const { RefCell::new(Vec::new()) };
}

/// One panel's pixels as a texture, rebuilt only when the pixels change: the views read live
/// machine state, so their bytes differ frame to frame while a game runs.
fn view_texture(tool: crate::tools::Tool, image: &crate::tools::Image) -> Texture2D {
    let stamp = fnv1a64(&image.rgba);
    VIEWS.with(|cell| {
        let mut views = cell.borrow_mut();
        let id = tool as u8;
        if let Some(cached) = views.iter_mut().find(|cached| cached.tool == id) {
            if cached.stamp != stamp
                || cached.texture.width() != f32::from(image.width)
                || cached.texture.height() != f32::from(image.height)
            {
                let made = Texture2D::from_rgba8(image.width, image.height, &image.rgba);
                made.set_filter(FilterMode::Nearest);
                cached.texture = made;
                cached.stamp = stamp;
            }
            return cached.texture.clone();
        }
        let made = Texture2D::from_rgba8(image.width, image.height, &image.rgba);
        made.set_filter(FilterMode::Nearest);
        views.push(CachedView {
            tool: id,
            stamp,
            texture: made.clone(),
        });
        made
    })
}

/// FNV-1a 64 over the panel's pixels: the cache's cheap "did anything change" test.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

struct CachedThumb {
    state: PathBuf,
    stamp: (Option<SystemTime>, u64),
    texture: Texture2D,
}

thread_local! {
    static THUMB: RefCell<Option<CachedThumb>> = const { RefCell::new(None) };
}

/// The selected slot's picture as a texture, reloaded when the file changes.
fn thumb_texture(app: &App) -> Option<Texture2D> {
    let system = app.system()?;
    let state = states::state_path(app.paths(), system, app.rom()?, states::selected_slot(app));
    let meta = std::fs::metadata(thumb::thumb_path(&state, system)).ok()?;
    let stamp = (meta.modified().ok(), meta.len());
    THUMB.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(cached) = cache.as_ref()
            && cached.state == state
            && cached.stamp == stamp
        {
            return Some(cached.texture.clone());
        }
        let image = thumb::picture(&state, system)?;
        let texture = Texture2D::from_rgba8(image.width as u16, image.height as u16, &image.rgba);
        texture.set_filter(FilterMode::Nearest);
        *cache = Some(CachedThumb {
            state,
            stamp,
            texture: texture.clone(),
        });
        Some(texture)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout {
            dw: 300.0,
            slots: vec![Slot {
                index: 0,
                y: 100.0,
                h: 24.0,
                arrows: false,
                item: true,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn the_header_gives_the_page_and_the_file_a_line_each() {
        // #125: the parent line and the page title shared a band, so the game's file name was
        // drawn over `Main menu`. Every page, every name: the two bands must not touch.
        for level in menu::Level::ALL {
            for name in ["", "Zelda.gb", "a game with a rather long name.sfc"] {
                let lines = header_lines(level, name);
                assert_eq!(lines[1].text, level.title(), "{level:?} keeps its title");
                let (first_top, first_bottom) = lines[0].extent();
                let (second_top, second_bottom) = lines[1].extent();
                assert!(
                    first_bottom <= second_top,
                    "{level:?} with {name:?}: {:?} ends at {first_bottom} but {:?} starts at \
                     {second_top}",
                    lines[0].text,
                    lines[1].text
                );
                assert!(
                    first_top >= 0.0,
                    "{level:?} with {name:?}: header starts above 0"
                );
                assert!(
                    second_bottom <= menu::HEADER_H,
                    "{level:?} with {name:?}: header runs past its rule"
                );
            }
        }
        // On the top page the first line names the running file; the second is the page.
        assert_eq!(
            header_lines(menu::Level::Top, "Zelda.gb")[0].text,
            "Zelda.gb"
        );
        assert_eq!(header_lines(menu::Level::Top, "")[0].text, "No game loaded");
    }

    #[test]
    fn a_notice_has_a_chip_on_screen_when_the_bar_is_off() {
        // #130: with the status bar off, a notice is painted on its own chip. The geometry is
        // the draw state a unit test can see: the chip is inside the window, above the bottom
        // edge, and its text baseline is inside it.
        for (win_w, win_h, text_w) in [
            (960.0, 720.0, 180.0),
            (320.0, 240.0, 180.0),
            (200.0, 120.0, 500.0),
        ] {
            let (x, y, w, h) = notice_chip(text_w, win_w, win_h);
            assert!(x >= 0.0 && y >= 0.0, "{win_w}x{win_h}: chip at ({x}, {y})");
            assert!(
                y + h <= win_h,
                "{win_w}x{win_h}: chip runs off the bottom ({y} + {h})"
            );
            if w + status_bar::PAD <= win_w {
                assert!(
                    x + w <= win_w,
                    "{win_w}x{win_h}: chip runs off the right ({x} + {w})"
                );
            }
            let baseline = notice_baseline(win_h);
            assert!(
                baseline > y && baseline <= y + h,
                "{win_w}x{win_h}: baseline {baseline} outside the chip {y}..{}",
                y + h
            );
        }

        // The bar-off path takes its text from the notice the app holds: a failed save's error
        // is there to paint, and a clean state paints nothing.
        let mut state = BarState::default();
        assert_eq!(notice_overlay(&state), None);
        state.notice = Some("cannot write state: disk full".to_string());
        state.notice_error = true;
        assert_eq!(
            notice_overlay(&state),
            Some(("cannot write state: disk full", true))
        );
    }

    #[test]
    fn the_thumb_centres_on_the_state_row_at_half_size() {
        let layout = layout();
        let (x, y, w, h) = thumb_rect(&layout, &layout.slots[0], (160, 144), 960.0, 720.0, true)
            .expect("the picture fits");
        assert_eq!((x, y, w, h), (308.0, 76.0, 80.0, 72.0));
    }

    /// UI1: a file row keeps its label whole, whatever the file is called; other rows halve.
    #[test]
    fn a_file_name_gives_way_to_its_label() {
        let (dw, label_w) = (320.0, 147.0);
        let room = value_room(dw, 0.0, Some(label_w));
        let left = dw - menu::ITEM_X - menu::ROW_INSET - (room + menu::ROW_INSET);
        assert!(left >= label_w, "{left} < {label_w}");
        assert_eq!(value_room(dw, 0.0, None), (dw - menu::ITEM_X) / 2.0);
        assert_eq!(value_room(dw, 0.0, Some(dw)), 40.0);
    }

    #[test]
    fn the_thumb_is_dropped_when_the_strip_is_too_narrow() {
        let layout = layout();
        assert_eq!(
            thumb_rect(&layout, &layout.slots[0], (160, 144), 380.0, 720.0, true),
            None
        );
    }

    #[test]
    fn the_thumb_is_dropped_when_the_window_is_too_short() {
        let layout = layout();
        assert_eq!(
            thumb_rect(&layout, &layout.slots[0], (160, 144), 960.0, 100.0, true),
            None
        );
    }

    fn est_width(text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * CHAR_W_AT_16 * size / 16.0
    }

    /// #273 (F1, F4): the idle window and the refusal screen both show a real "Open ROM..." button
    /// inside the window, and its hit box is the drawn box.
    #[test]
    fn the_open_rom_button_sits_inside_the_window_on_both_screens() {
        for (w, h) in [(960.0, 720.0), (320.0, 240.0), (200.0, 120.0)] {
            let refusal = refusal_button(
                w,
                h,
                "refused: this synthetic message is long enough to wrap onto a second line on a \
                 small window",
            );
            for rect in [idle_button(w, h), refusal] {
                let (x, y, bw, bh) = rect;
                assert!(bw > 0.0 && bh > 0.0, "{w}x{h}: empty button {rect:?}");
                assert!(
                    x >= 0.0 && x + bw <= w,
                    "{w}x{h}: {rect:?} runs past the right edge"
                );
                assert!(
                    y >= 0.0 && y + bh <= h,
                    "{w}x{h}: {rect:?} runs past the bottom edge"
                );
                let (cx, cy) = (x + bw / 2.0, y + bh / 2.0);
                assert!(
                    on_button(rect, cx, cy),
                    "{w}x{h}: the centre is on the button"
                );
                assert!(
                    !on_button(rect, x + bw, cy),
                    "{w}x{h}: the right edge is outside"
                );
                assert!(
                    !on_button(rect, cx, y + bh),
                    "{w}x{h}: the bottom edge is outside"
                );
            }
        }
    }

    /// #273 (F1, F4): a click on the button on the idle window or the refusal screen opens the
    /// ROM picker; a click elsewhere, or with the drawer open, does nothing.
    #[test]
    fn a_click_on_the_open_rom_button_asks_for_a_rom() {
        let root = std::env::temp_dir().join(format!("tendyemu-draw-click-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the scratch folder is writable");
        let mut app = App::new(crate::paths::Paths::new(&root));
        let (w, h) = (960.0, 720.0);

        let idle = idle_button(w, h);
        let (cx, cy) = (idle.0 + idle.2 / 2.0, idle.1 + idle.3 / 2.0);
        assert!(
            screen_click(&mut app, cx, cy, w, h),
            "the idle button takes a click"
        );
        assert!(
            !screen_click(&mut app, cx, idle.1 - 80.0, w, h),
            "a click above the button does nothing"
        );

        // The drawer owns every click while it is open.
        app.menu_mut().open();
        assert!(
            !screen_click(&mut app, cx, cy, w, h),
            "an open drawer takes no idle click"
        );
        app.menu_mut().close();

        // The refusal screen has the button too, at its own placement.
        let junk = root.join("junk.xyz");
        std::fs::write(&junk, [0u8; 64]).expect("the scratch file is writable");
        app.open(&junk).expect_err("64 bytes of nothing is refused");
        let why = app.refusal().expect("the refusal is kept").to_string();
        let rect = refusal_button(w, h, &why);
        let (cx, cy) = (rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0);
        assert!(
            screen_click(&mut app, cx, cy, w, h),
            "the refusal button takes a click"
        );
        assert!(
            app.refusal().is_some(),
            "a click on the button does not dismiss the refusal"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #273 (F2): the drawer painted only the first hint line; both are painted now for every
    /// page, with the row count, and the footer fits inside its height and the drawer's width.
    #[test]
    fn every_page_footer_draws_both_hints_and_the_row_count() {
        for level in menu::Level::ALL {
            let mut menu = Menu::new();
            menu.open();
            menu.set_level(level);
            let lines = footer_lines(&menu, 320.0);
            let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
            for hint in menu::hints(level, false) {
                assert!(
                    texts.contains(&hint),
                    "{level:?}: the footer does not draw {hint:?}: {texts:?}"
                );
            }
            for line in &lines {
                assert!(
                    line.offset + 4.0 <= menu::FOOTER_H,
                    "{level:?}: {:?} at {} runs past the footer height {}",
                    line.text,
                    line.offset,
                    menu::FOOTER_H
                );
                assert!(
                    menu::ROW_X + est_width(&line.text, line.size) + menu::ROW_INSET <= 320.0,
                    "{level:?}: {:?} is too wide for the 320 px drawer",
                    line.text
                );
            }
            // A row awaiting a rebind has both of its own hints too.
            for hint in menu::hints(level, true) {
                assert!(!hint.is_empty(), "{level:?}: a rebind hint is empty");
            }
        }

        // The row count shares the first hint line and still fits beside the longest hint.
        let root =
            std::env::temp_dir().join(format!("tendyemu-draw-footer-{}", std::process::id()));
        let app = App::new(crate::paths::Paths::new(root));
        let mut menu = Menu::new();
        menu.open();
        menu.set_rows(menu::Rows::collect(&app));
        let lines = footer_lines(&menu, 320.0);
        let count = lines
            .iter()
            .find(|line| line.right)
            .expect("the row count is drawn");
        assert_eq!(count.text, menu.count_label());
        assert_eq!(count.offset, FOOTER_HINT_Y);
        let hint = lines
            .iter()
            .find(|line| line.text == menu::hints(menu.level(), false)[0])
            .expect("the first hint line is drawn");
        assert_eq!(
            hint.offset, count.offset,
            "the count sits on the first hint line"
        );
        let gap = 12.0;
        for shown in [count.text.as_str(), "99 of 99"] {
            assert!(
                menu::ROW_X
                    + est_width(&hint.text, hint.size)
                    + gap
                    + est_width(shown, count.size)
                    + menu::ROW_INSET
                    <= 320.0,
                "the row count {shown:?} collides with {:?}",
                hint.text
            );
        }
    }

    /// #274: the selected row's value is drawn in TEXT over FILL, above WCAG AA's 4.5:1.
    #[test]
    fn the_selected_value_reads_at_wcag_aa() {
        assert_eq!(value_color(true), TEXT);
        assert_eq!(value_color(false), DIM);
        let selected = contrast_ratio(value_color(true), FILL);
        assert!(
            selected >= 4.5,
            "the selected value on FILL is {selected:.2}:1"
        );
        let dim = contrast_ratio(DIM, FILL);
        assert!(
            dim < 4.5,
            "DIM on FILL was expected to be below AA, got {dim:.2}:1"
        );
        // #274: a hovered (not selected) value is DIM on HOVER; it reads at AA too.
        let hovered = contrast_ratio(DIM, HOVER);
        assert!(hovered >= 4.5, "a hovered value on HOVER is {hovered:.2}:1");
    }

    /// #274: the row renderer reads `Row::hotkey`, and a row without one draws nothing.
    #[test]
    fn a_row_exposes_its_hotkey_for_drawing() {
        let save = menu::Row::action(
            "Save state",
            "Write the state to this slot",
            "F5",
            menu::Request::Reset,
        );
        assert_eq!(row_hotkey(&save), Some("F5"));
        let plain = menu::Row::action(
            "Quit",
            "Write the battery and close",
            "",
            menu::Request::Quit,
        );
        assert_eq!(row_hotkey(&plain), None);
    }

    /// #274: a page longer than the list box gets a thumb inside the track; a page that fits
    /// gets none, and the thumb reaches the bottom at the last page.
    #[test]
    fn the_scrollbar_marks_only_pages_that_scroll() {
        let slots = (0..8)
            .map(|index| Slot {
                index,
                y: 44.0 + index as f32 * 22.0,
                h: 22.0,
                arrows: false,
                item: true,
            })
            .collect();
        let page = Layout {
            dw: 320.0,
            compact: false,
            size: 16.0,
            list_top: 44.0,
            list_bottom: 220.0,
            slots,
        };
        assert!(
            scroll_thumb(&page, 8, 0).is_none(),
            "a page that fits has no scrollbar"
        );
        let (x, top, w, h) = scroll_thumb(&page, 24, 0).expect("a long page has a thumb");
        assert!(
            x > 300.0 && x + w <= 320.0,
            "the thumb sits in the right margin"
        );
        assert_eq!(top, 46.0);
        assert!(h >= 12.0 && top + h <= 218.0);
        let (_, bottom, _, bottom_h) =
            scroll_thumb(&page, 24, 16).expect("the last page has a thumb");
        assert!(bottom >= top, "the thumb walks down the track");
        assert!(
            (bottom + bottom_h - 218.0).abs() < 0.01,
            "the thumb ends at the track's bottom on the last page"
        );
        let (_, past, _, _) = scroll_thumb(&page, 24, 100).expect("a clamped first still maps");
        assert_eq!(past, bottom, "a first past the end clamps to the last page");
    }

    /// #273 (F5): one sentence for the menu key across the idle hint, the notices and the
    /// README, and no source string names M as the menu key.
    #[test]
    fn the_menu_key_is_named_once_everywhere() {
        assert_eq!(MENU_KEY_HINT, "Press Esc for the menu");
        assert!(
            idle_hints(false).contains(&MENU_KEY_HINT),
            "the idle window uses the shared sentence"
        );
        let readme = include_str!("../../../README.md");
        assert!(
            readme.replace('`', "").contains(MENU_KEY_HINT),
            "the README uses the shared sentence"
        );
        let wrong = format!("menu ({})", 'M');
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&source).expect("the source folder reads") {
            let path = entry.expect("an entry reads").path();
            if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).expect("a source file reads");
                assert!(
                    !text.contains(&wrong),
                    "{} names M as the menu key",
                    path.display()
                );
            }
        }
    }
}
