//! The achievements list and the unlock popup, as plain text for the window to paint.
//!
//! The list is the page section A asks for ("User must be able to conveniently access the list of
//! achievements"): title, description, locked/unlocked and Measured progress, plus the Trigger
//! indicator from section A.

use super::session::Session;

/// The list panel's whole content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    pub title: String,
    pub lines: Vec<String>,
}

/// One unlock message, shown for `frames` rendered frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Popup {
    pub text: String,
    pub frames: u32,
}

/// How long an unlock stays on screen, in frames (about four seconds at 60 fps).
pub const POPUP_FRAMES: u32 = 240;

impl Popup {
    pub fn unlock(title: &str, points: u32) -> Popup {
        Popup {
            text: format!("Achievement unlocked: {title} ({points})"),
            frames: POPUP_FRAMES,
        }
    }
}

/// The panel for `session`, or the reason there is none.
pub fn panel(session: Option<&Session>, hardcore: bool) -> Panel {
    let mode = if hardcore { " · hardcore" } else { "" };
    let Some(session) = session else {
        return Panel {
            title: format!("Achievements{mode}"),
            lines: vec!["No achievement set for this game.".to_string()],
        };
    };
    let lines = session.lines();
    let earned = lines.iter().filter(|line| line.unlocked).count();
    let mut out = Vec::with_capacity(lines.len() * 2);
    for line in &lines {
        let state = match (line.unlocked, line.primed) {
            (true, _) => "X",
            (false, true) => "!",
            (false, false) => " ",
        };
        out.push(format!(
            "[{state}] {} {}  ({} pts)",
            line.id, line.title, line.points
        ));
        if !line.description.is_empty() {
            out.push(format!("      {}", line.description));
        }
        if let Some((current, target)) = line.progress {
            out.push(format!("      progress {current}/{target}"));
        }
        if line.primed {
            out.push("      TRIGGER READY".to_string());
        }
    }
    Panel {
        title: format!("Achievements {earned}/{} earned{mode}", lines.len()),
        lines: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra::set::Set;
    use tendy_core::SystemKind;

    #[test]
    fn no_session_says_so() {
        let panel = panel(None, false);
        assert_eq!(panel.lines.len(), 1);
        assert!(panel.lines[0].contains("No achievement set"));
    }

    #[test]
    fn a_locked_and_an_unlocked_achievement_are_marked() {
        let set = Set::parse(
            "achievement 1\ntitle: One\ndescription: Do a thing\ncore:\n  0xH0010=1\n\
             achievement 2\ntitle: Two\ncore:\n  0xH0011=2\n",
        )
        .unwrap();
        let mut session = Session::new(SystemKind::Nes, [0u8; 16], set, &["2".to_string()]);
        struct Mem;
        impl crate::ra::memory::Reader for Mem {
            fn byte(&mut self, _addr: u32) -> Option<u8> {
                Some(0)
            }
        }
        session.update(&mut Mem);
        let panel = panel(Some(&session), true);
        assert_eq!(panel.title, "Achievements 1/2 earned · hardcore");
        assert!(panel.lines.iter().any(|line| line.starts_with("[ ] 1 One")));
        assert!(panel.lines.iter().any(|line| line.starts_with("[X] 2 Two")));
    }
}
