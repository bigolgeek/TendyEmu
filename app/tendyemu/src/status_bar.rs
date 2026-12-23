//! The status bar: one line under the picture (DESIGN §6.1, §7.7).
//!
//! The words are the GB front end's, over whatever core is running. A narrow bar drops the title
//! first, then counts the stat fields it had to leave out (`+N`); `MUTE`/`PAUSED` and the notice
//! stay to the end. A held rewind puts `REW` in the speed slot, as the GB front end did (#82).

use tendy_core::SystemKind;

/// The bar's height, taken off the bottom of the window.
pub const BAR_H: f32 = 24.0;
/// How long a notice stays up: a plain one for two seconds plus reading time, six at most; an
/// error for ten.
pub fn notice_secs(text: &str, error: bool) -> f64 {
    if error {
        10.0
    } else {
        (2.0 + 0.05 * text.chars().count() as f64).min(6.0)
    }
}
/// The bar's left and right padding.
pub const PAD: f32 = 8.0;
/// The separator between two words.
pub const SEP_W: f32 = 13.0;
/// The gap before the right-hand notice slot.
pub const WORD_GAP: f32 = 12.0;
/// A field never gets narrower than this: `000.0 fps`, the widest a broken clock can print.
pub const FPS_MIN: &str = "000.0 fps";

/// Everything one frame's bar line is drawn from.
#[derive(Clone, Debug, PartialEq)]
pub struct BarState {
    /// The ROM's file name, empty when no game is open.
    pub title: String,
    pub fps: f64,
    /// The rate the pacer aims at: the running core's own.
    pub target_fps: f64,
    /// The session speed: 0.25 or 0.5 while slowed, 1.0 at 1x, 2.0-4.0 while fast-forwarding.
    pub speed: f64,
    /// The running system, drawn as one word. `None` before a game opens.
    pub system: Option<SystemKind>,
    /// The title of the Sufami Turbo mini cartridge in slot B, when the adaptor's second socket is
    /// full. Slot B shows in the status bar only (`01-addons.md` §1.5).
    pub sufami_b: Option<String>,
    /// The disc in the drive: a 64DD disk titled by its four ID bytes (`01-addons.md` §4.2, §4.5),
    /// or a GameCube disc by its six-byte disc ID (`06-gamecube.md` §6 row 13).
    pub disk: Option<String>,
    /// The cartridge's storage as the machine names it (`SRAM`, `none`, `mapper 4`).
    pub cart: String,
    pub frame: u64,
    /// Whether the optional frame-time field is on ([`crate::settings::Row::FrameTime`], #152).
    pub frame_time: bool,
    /// Frames the pacer could not run, since this game opened (#152).
    pub dropped: u64,
    pub muted: bool,
    /// A real pause: the only thing that puts the `PAUSED` word on the bar.
    pub paused: bool,
    /// The run-ahead in force (#49): `RA n` after the title while `n > 0`, and the frame count is
    /// the committed one, never the speculative frames.
    pub run_ahead: usize,
    /// A rewind key is held: the speed slot says `REW` instead of `1x` (#82).
    pub rewinding: bool,
    /// The record module is writing a file (WAV, GIF or MP4): the bar says `REC` (#151).
    pub recording: bool,
    /// An AVI capture is running: the bar says `REC AVI` (#151).
    pub recording_avi: bool,
    /// A movie is recording or playing: `REC n` or `PLAY n/total` (#51).
    pub movie: Option<String>,
    /// How many cheat codes are switched on; `CHEATS n` is drawn while it is not zero (#47).
    pub cheats: usize,
    /// A card is in front of the e-Reader's sensor: the bar says `CARD` (#204).
    pub card: bool,
    /// Held for any reason (a pause, the drawer, no game). The fps slot dashes for every held
    /// state; `PAUSED` does not.
    pub held: bool,
    /// The debugger panel is open: the bar says `DEBUG` after the title (#48).
    pub debug: bool,
    /// Execute breakpoints armed: the bar says `BRK n` (#48).
    pub breakpoints: usize,
    /// Hardcore mode is on: the bar says `HC` (#52, compliance section E).
    pub hardcore: bool,
    /// An achievement is Primed: the bar says `TRIG` (#52).
    pub trigger: bool,
    /// The instruction trace is running: the bar says `TRACE` (#48).
    pub trace: bool,
    /// The trace file reached its cap while the ring kept recording: the bar says `TRACE FULL`.
    pub trace_full: bool,
    /// The notice in the right-hand slot.
    pub notice: Option<String>,
    /// Whether the notice is an error (it gets the error chip).
    pub notice_error: bool,
}

impl Default for BarState {
    fn default() -> BarState {
        BarState {
            title: String::new(),
            fps: 0.0,
            target_fps: 60.0,
            speed: 1.0,
            system: None,
            sufami_b: None,
            disk: None,
            cart: String::new(),
            frame: 0,
            frame_time: false,
            dropped: 0,
            muted: false,
            paused: false,
            run_ahead: 0,
            rewinding: false,
            recording: false,
            recording_avi: false,
            movie: None,
            cheats: 0,
            card: false,
            held: true,
            debug: false,
            breakpoints: 0,
            hardcore: false,
            trigger: false,
            trace: false,
            trace_full: false,
            notice: None,
            notice_error: false,
        }
    }
}

impl BarState {
    /// The speed slot's text: `0.25x`, `0.5x`, `1x`, ... `4x`, or `REW` while a rewind key is held.
    pub fn speed_label(&self) -> String {
        if self.rewinding {
            "REW".to_string()
        } else {
            format!("{}x", self.speed)
        }
    }

    /// The rate slot's text: empty with no game, dashes while a game's loop is held, else the
    /// rate.
    pub fn fps_label(&self) -> String {
        if self.system.is_none() {
            String::new()
        } else if self.held {
            "-000.0 fps".to_string()
        } else {
            format!("{:03.1} fps", self.fps.min(999.9))
        }
    }

    /// The frame-time slot's text (#152): milliseconds per emulated frame, from the same window
    /// the rate is read over. Empty before a game runs and while the loop is held, where there is
    /// no frame to time.
    pub fn frame_ms_label(&self) -> String {
        if self.system.is_none() || self.held || self.fps <= 0.0 {
            String::new()
        } else {
            format!("{:.1} ms", 1_000.0 / self.fps)
        }
    }

    /// The drop slot's text (#152): the frames the catch-up limit refused, as a count.
    pub fn dropped_label(&self) -> String {
        format!("{} drop", self.dropped)
    }

    /// The system slot's word: `GB`, `GBA`, `NES`, `SNES`, `N64`, and the new systems' short names.
    pub fn system_label(&self) -> &'static str {
        match self.system {
            Some(SystemKind::Gb) => "GB",
            Some(SystemKind::Gba) => "GBA",
            Some(SystemKind::Nes) => "NES",
            Some(SystemKind::Snes) => "SNES",
            Some(SystemKind::N64) => "N64",
            Some(SystemKind::VirtualBoy) => "VB",
            Some(SystemKind::GameAndWatch) => "G&W",
            Some(SystemKind::PokemonMini) => "PM",
            Some(SystemKind::Nds) => "DS",
            Some(SystemKind::Gc) => "GC",
            None => "",
        }
    }
}

/// What a word is for the drop rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordKind {
    /// The ROM title: the first thing dropped.
    Title,
    /// `MUTE`, `PAUSED`: never dropped before a stat field.
    Word,
    /// The right-hand notice slot.
    Notice,
    /// A stat field (`59.7 fps`, `1x`, ...).
    Stat,
}

/// One word of the bar line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub kind: WordKind,
}

/// The words of the left-hand group, in the order the bar draws them: title, `MUTE`, `PAUSED`,
/// then the stat fields. The notice is not here: it owns the right-hand slot.
pub fn status_words(state: &BarState) -> Vec<Word> {
    let mut words = Vec::new();
    if !state.title.is_empty() {
        words.push(Word {
            text: state.title.clone(),
            kind: WordKind::Title,
        });
    }
    // §1.5: the Sufami Turbo's second socket is named on the bar, with the title it belongs to.
    // It is a stat field, so a bar too narrow for it counts it out rather than overflowing.
    if let Some(title) = &state.sufami_b {
        words.push(Word {
            text: format!("B: {title}"),
            kind: WordKind::Stat,
        });
    }
    // §4.5: a disk in the drive is named by its ID, so the player can tell two disks apart.
    if let Some(title) = &state.disk {
        words.push(Word {
            text: format!("D: {title}"),
            kind: WordKind::Stat,
        });
    }
    // #49: the run-ahead amount sits with the title, while it is on.
    if state.run_ahead > 0 {
        words.push(Word {
            text: format!("RA {}", state.run_ahead),
            kind: WordKind::Word,
        });
    }
    if state.muted {
        words.push(Word {
            text: "MUTE".to_string(),
            kind: WordKind::Word,
        });
    }
    if state.paused {
        words.push(Word {
            text: "PAUSED".to_string(),
            kind: WordKind::Word,
        });
    }
    // #48: the panel and its breakpoints are words after the title, so a game that stops by a
    // breakpoint says why without the panel's help.
    if state.debug {
        words.push(Word {
            text: "DEBUG".to_string(),
            kind: WordKind::Word,
        });
    }
    if state.breakpoints > 0 {
        words.push(Word {
            text: format!("BRK {}", state.breakpoints),
            kind: WordKind::Word,
        });
    }
    // #52: the hardcore mark is never dropped, and the Trigger indicator says a challenge is
    // about to complete.
    if state.hardcore {
        words.push(Word {
            text: "HC".to_string(),
            kind: WordKind::Word,
        });
    }
    if state.trigger {
        words.push(Word {
            text: "TRIG".to_string(),
            kind: WordKind::Word,
        });
    }
    // #48: a trace running is a session long enough to forget, so the bar says it while it runs —
    // and says the file stopped once it reaches its cap, because the ring records on.
    if state.trace {
        words.push(Word {
            text: if state.trace_full {
                "TRACE FULL"
            } else {
                "TRACE"
            }
            .to_string(),
            kind: WordKind::Word,
        });
    }
    // #151: a capture that is running is said for as long as it runs, and never dropped: a
    // player who forgets a recording is on fills the disk.
    if state.recording {
        words.push(Word {
            text: "REC".to_string(),
            kind: WordKind::Word,
        });
    }
    if state.recording_avi {
        words.push(Word {
            text: "REC AVI".to_string(),
            kind: WordKind::Word,
        });
    }
    // #51: a movie names the frame it is on, and is exactly as hard to forget as a capture.
    if let Some(movie) = &state.movie {
        words.push(Word {
            text: movie.clone(),
            kind: WordKind::Word,
        });
    }
    // #47: how many cheat codes are on, right after the title's words and never dropped — a player
    // must be able to tell a game running under a code from one that is not.
    if state.cheats > 0 {
        words.push(Word {
            text: format!("CHEATS {}", state.cheats),
            kind: WordKind::Word,
        });
    }
    // #204: a card in the e-Reader's slot is a thing a player can forget is there.
    if state.card {
        words.push(Word {
            text: "CARD".to_string(),
            kind: WordKind::Word,
        });
    }
    if let Some(system) = state.system {
        words.push(Word {
            text: system.display_name().to_string(),
            kind: WordKind::Stat,
        });
    }
    let fps = state.fps_label();
    if !fps.is_empty() {
        words.push(Word {
            text: fps,
            kind: WordKind::Stat,
        });
    }
    // #152: the optional frame-time field. Both words are stat fields, so a narrow bar counts
    // them out with the rest; the drop count is only worth a slot while a frame was timed.
    if state.frame_time {
        let ms = state.frame_ms_label();
        if !ms.is_empty() {
            words.push(Word {
                text: ms,
                kind: WordKind::Stat,
            });
            words.push(Word {
                text: state.dropped_label(),
                kind: WordKind::Stat,
            });
        }
    }
    words.push(Word {
        text: state.speed_label(),
        kind: WordKind::Stat,
    });
    if !state.cart.is_empty() {
        words.push(Word {
            text: state.cart.clone(),
            kind: WordKind::Stat,
        });
    }
    words
}

/// The words that fit `width_px`, by the drop rule, and how many stat fields were left out.
///
/// One pass: everything; then the title goes; then stat fields from the right, each counted. A
/// `Word` and the notice are never dropped — a bar too narrow even for them overflows, which is
/// better than hiding `PAUSED`.
pub fn fitted(words: &[Word], width_px: f32, char_w: f32) -> (Vec<Word>, usize) {
    let char_w = if char_w > 0.0 { char_w } else { 7.0 };
    let width = |words: &[Word]| -> f32 {
        let chars: usize = words.iter().map(|word| word.text.chars().count()).sum();
        let gaps = words.len().saturating_sub(1) as f32 * WORD_GAP;
        chars as f32 * char_w + gaps
    };
    if width(words) <= width_px {
        return (words.to_vec(), 0);
    }
    let without_title: Vec<Word> = words
        .iter()
        .filter(|word| word.kind != WordKind::Title)
        .cloned()
        .collect();
    if width(&without_title) <= width_px {
        return (without_title, 0);
    }
    let mut kept = without_title;
    let mut dropped = 0;
    while width(&kept) > width_px {
        let Some(at) = kept.iter().rposition(|word| word.kind == WordKind::Stat) else {
            break;
        };
        kept.remove(at);
        dropped += 1;
    }
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> BarState {
        BarState {
            title: "Zelda".to_string(),
            fps: 59.7,
            target_fps: 59.7275,
            speed: 1.0,
            system: Some(SystemKind::Snes),
            sufami_b: None,
            disk: None,
            cart: "SRAM".to_string(),
            frame: 10,
            frame_time: false,
            dropped: 0,
            muted: false,
            paused: false,
            run_ahead: 0,
            rewinding: false,
            recording: false,
            recording_avi: false,
            movie: None,
            cheats: 0,
            card: false,
            held: false,
            debug: false,
            breakpoints: 0,
            hardcore: false,
            trigger: false,
            trace: false,
            trace_full: false,
            notice: None,
            notice_error: false,
        }
    }

    #[test]
    fn the_words_run_title_then_words_then_stats() {
        let words = status_words(&state());
        assert_eq!(words[0].kind, WordKind::Title);
        assert!(words.iter().any(|word| word.text == "59.7 fps"));
        assert!(words.iter().any(|word| word.text == "1x"));
        assert!(words.iter().any(|word| word.text == "Super NES"));
    }

    #[test]
    fn a_longer_notice_stays_longer_up_to_six_seconds() {
        assert_eq!(notice_secs("", false), 2.0);
        assert_eq!(notice_secs(&"x".repeat(40), false), 4.0);
        assert_eq!(notice_secs(&"x".repeat(500), false), 6.0);
        assert_eq!(notice_secs("x", true), 10.0);
    }

    #[test]
    fn a_trace_that_filled_its_file_says_so_on_the_bar() {
        let mut state = state();
        state.trace = true;
        assert!(status_words(&state).iter().any(|word| word.text == "TRACE"));
        // The ring is still on after the file stops, so the word changes rather than vanishing.
        state.trace_full = true;
        assert!(
            status_words(&state)
                .iter()
                .any(|word| word.text == "TRACE FULL")
        );
    }

    #[test]
    fn a_held_loop_dashes_the_rate_but_a_pause_adds_the_word() {
        let mut state = state();
        state.held = true;
        assert_eq!(state.fps_label(), "-000.0 fps");
        state.paused = true;
        assert!(
            status_words(&state)
                .iter()
                .any(|word| word.text == "PAUSED")
        );
    }

    #[test]
    fn no_game_leaves_the_rate_slot_empty() {
        let mut state = state();
        state.system = None;
        state.held = true;
        assert_eq!(state.fps_label(), "");
        let words = status_words(&state);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert!(!texts.contains(&"-000.0 fps"), "{texts:?}");
        assert!(!texts.contains(&"000.0 fps"), "{texts:?}");
    }

    #[test]
    fn a_held_rewind_puts_rew_in_the_speed_slot() {
        let mut state = state();
        assert_eq!(state.speed_label(), "1x");
        state.rewinding = true;
        state.held = true;
        assert_eq!(state.speed_label(), "REW");
        assert_eq!(state.fps_label(), "-000.0 fps");
        let words = status_words(&state);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert!(texts.contains(&"REW"), "{texts:?}");
        assert!(
            !texts.contains(&"PAUSED"),
            "a rewind is not a pause: {texts:?}"
        );
        // The GB front end's rule: REW is a stat field, so it may be dropped on a narrow bar.
        assert!(
            words
                .iter()
                .any(|word| word.text == "REW" && word.kind == WordKind::Stat),
            "REW is a stat field"
        );
    }

    #[test]
    fn the_optional_frame_time_field_is_two_droppable_stats() {
        // #152: off by default, so the bar is unchanged; on, the ms per frame and the drop count
        // join the stat fields and a narrow bar may count them out.
        let mut state = state();
        assert!(
            !status_words(&state)
                .iter()
                .any(|word| word.text.ends_with(" ms")),
            "the field is off unless the setting names it"
        );
        state.frame_time = true;
        state.dropped = 7;
        let words = status_words(&state);
        // 1000 / 59.7 is 16.75 ms, printed to one decimal.
        let ms = words
            .iter()
            .find(|word| word.text == "16.8 ms")
            .expect("the frame time is on the bar");
        assert_eq!(ms.kind, WordKind::Stat, "a field the bar may drop");
        let drops = words
            .iter()
            .find(|word| word.text == "7 drop")
            .expect("the drop count is on the bar");
        assert_eq!(drops.kind, WordKind::Stat, "a field the bar may drop");

        // A held loop has no frame to time, so neither word is there.
        state.held = true;
        state.frame_time = true;
        let texts: Vec<String> = status_words(&state)
            .iter()
            .map(|word| word.text.clone())
            .collect();
        assert!(!texts.iter().any(|text| text.ends_with(" ms")), "{texts:?}");
        assert!(
            !texts.iter().any(|text| text.ends_with(" drop")),
            "{texts:?}"
        );

        // On the narrowest bar the two fields go with the other stats, and are counted.
        state.held = false;
        let words = status_words(&state);
        let (kept, dropped) = fitted(&words, 0.0, 7.0);
        assert_eq!(dropped, 6, "system, rate, ms, drop, speed and storage");
        assert!(!kept.iter().any(|word| word.text.ends_with(" ms")));
    }

    #[test]
    fn a_running_code_list_is_named_on_the_bar_and_never_dropped() {
        // #47: the count holds while any code is on, and a narrow bar may not count it out.
        let mut state = state();
        assert!(
            !status_words(&state)
                .iter()
                .any(|word| word.text.starts_with("CHEATS")),
            "no code, no word"
        );
        state.cheats = 2;
        let words = status_words(&state);
        let at = words
            .iter()
            .position(|word| word.text == "CHEATS 2")
            .expect("the count is on the bar");
        assert_eq!(words[at].kind, WordKind::Word);
        assert_eq!(
            words[at - 1].kind,
            WordKind::Title,
            "the word follows the title"
        );
        let (kept, _) = fitted(&words, 0.0, 7.0);
        assert!(kept.iter().any(|word| word.text == "CHEATS 2"));
    }

    #[test]
    fn a_sufami_slot_b_is_named_on_the_bar_with_the_title() {
        // Spec 01 §1.5: the second socket shows in the status bar only. It sits with the title,
        // and a bar too narrow for it drops it with the other stat fields.
        let mut state = state();
        assert!(
            !status_words(&state)
                .iter()
                .any(|word| word.text.starts_with("B: ")),
            "an empty socket says nothing"
        );
        state.sufami_b = Some("GAME B".to_string());
        let words = status_words(&state);
        let at = words
            .iter()
            .position(|word| word.text == "B: GAME B")
            .expect("the second socket is named");
        assert_eq!(words[at].kind, WordKind::Stat);
        assert_eq!(words[at - 1].kind, WordKind::Title, "it follows the title");
        let (kept, dropped) = fitted(&words, 2.0, 7.0);
        assert_eq!(dropped, 5, "the five stat fields, slot B among them");
        assert!(kept.is_empty());
    }

    #[test]
    fn a_card_in_the_sensor_is_named_on_the_bar_and_never_dropped() {
        // #204: a card left in the e-Reader is easy to forget, so its word is a `Word`, not a stat.
        let mut state = state();
        assert!(!status_words(&state).iter().any(|word| word.text == "CARD"));
        state.card = true;
        let words = status_words(&state);
        let at = words
            .iter()
            .position(|word| word.text == "CARD")
            .expect("the card is on the bar");
        assert_eq!(words[at].kind, WordKind::Word);
        let (kept, _) = fitted(&words, 0.0, 7.0);
        assert!(kept.iter().any(|word| word.text == "CARD"));
    }

    #[test]
    fn a_narrow_bar_drops_the_title_first() {
        let words = status_words(&state());
        let width: f32 = 210.0;
        let (kept, dropped) = fitted(&words, width, 7.0);
        assert_eq!(
            dropped, 0,
            "no stat is counted while the title alone can go"
        );
        assert!(!kept.iter().any(|word| word.kind == WordKind::Title));
        assert!(kept.iter().any(|word| word.text == "59.7 fps"));
    }

    #[test]
    fn a_narrower_bar_counts_the_stats_it_had_to_leave_out() {
        let words = status_words(&state());
        let (kept, dropped) = fitted(&words, 2.0, 7.0);
        assert_eq!(dropped, 4, "the system, rate, speed and storage fields");
        assert!(kept.is_empty());
    }

    #[test]
    fn the_muted_word_survives_a_bar_too_narrow_for_anything() {
        let mut state = state();
        state.muted = true;
        state.paused = true;
        let words = status_words(&state);
        let (kept, _) = fitted(&words, 0.0, 7.0);
        let texts: Vec<&str> = kept.iter().map(|word| word.text.as_str()).collect();
        assert!(texts.contains(&"MUTE"));
        assert!(texts.contains(&"PAUSED"));
    }

    #[test]
    fn a_running_recording_is_named_on_the_bar_and_never_dropped() {
        // #151: the marker holds for as long as the capture runs, on the narrowest bar.
        let mut state = state();
        state.recording = true;
        let words = status_words(&state);
        let rec = words
            .iter()
            .find(|word| word.text == "REC")
            .expect("the record module's capture is named");
        assert_eq!(
            rec.kind,
            WordKind::Word,
            "REC is not a droppable stat field"
        );
        let (kept, _) = fitted(&words, 0.0, 7.0);
        assert!(kept.iter().any(|word| word.text == "REC"));

        // An AVI capture has its own marker, and both can be on at once.
        state.recording_avi = true;
        let texts: Vec<String> = status_words(&state)
            .iter()
            .map(|word| word.text.clone())
            .collect();
        assert!(texts.contains(&"REC".to_string()), "{texts:?}");
        assert!(texts.contains(&"REC AVI".to_string()), "{texts:?}");

        // Stopping both takes both words off.
        state.recording = false;
        state.recording_avi = false;
        assert!(
            !status_words(&state)
                .iter()
                .any(|word| word.text.starts_with("REC")),
            "a stopped capture leaves no marker"
        );
    }

    #[test]
    fn a_movie_is_named_on_the_bar_and_never_dropped() {
        // #51: the frame count of the take or the playback, never counted out.
        let mut state = state();
        state.movie = Some("PLAY 3/9".to_string());
        let words = status_words(&state);
        let word = words
            .iter()
            .find(|word| word.text == "PLAY 3/9")
            .expect("the movie is named");
        assert_eq!(word.kind, WordKind::Word);
        let (kept, _) = fitted(&words, 0.0, 7.0);
        assert!(kept.iter().any(|word| word.text == "PLAY 3/9"));
    }
}
