//! Hardcore mode's one policy module (#52), following sections B, E and G of the public Hardcore
//! Compliance Requirements page:
//! <https://docs.retroachievements.org/general/hardcore-compliance-requirements.html>
//!
//! Everything outside this module asks [`Mode::allows`]; nothing else keeps its own idea of what
//! hardcore permits. Run-ahead is deliberately not on the page's list and stays allowed.

use tendy_core::SystemKind;

/// One thing the page blocks while hardcore mode is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Built-in cheats and code entry (section B, first bullet).
    Cheats,
    /// Rewind and the session history's backwards scrub.
    Rewind,
    /// Slow motion, the sub-1x speeds.
    Slowdown,
    /// Frame advance.
    FrameAdvance,
    /// Loading a save state. Saving one stays allowed (section B and G).
    LoadState,
    /// The debugger panel and the memory view.
    Debugger,
    /// The core trace and cycle profiler.
    Trace,
    /// RAM search and the debug views that read memory.
    RamSearch,
    /// Movie playback or input recording; this build has neither yet.
    Movies,
    /// Lua or any other scripting; this build has none yet.
    Scripting,
    /// Creating a save state. Allowed in hardcore (section B), listed so the policy is the one
    /// place that says so.
    SaveState,
}

impl Action {
    /// The words the bar uses when the action is refused.
    pub fn refusal(self) -> &'static str {
        match self {
            Action::Cheats => "cheats are off in hardcore mode",
            Action::Rewind => "rewind is off in hardcore mode",
            Action::Slowdown => "slow motion is off in hardcore mode",
            Action::FrameAdvance => "frame advance is off in hardcore mode",
            Action::LoadState => "loading a save state is blocked in hardcore mode",
            Action::Debugger => "the debugger is off in hardcore mode",
            Action::Trace => "the trace is off in hardcore mode",
            Action::RamSearch => "RAM search is off in hardcore mode",
            Action::Movies => "movie playback is off in hardcore mode",
            Action::Scripting => "scripting is off in hardcore mode",
            Action::SaveState => "saving a state is allowed in hardcore mode",
        }
    }
}

/// The session's mode. Off by default until the network slice exists (section E: a default is
/// recommended, never required).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    on: bool,
}

impl Mode {
    /// A casual session.
    pub fn new() -> Mode {
        Mode { on: false }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn set(&mut self, on: bool) {
        self.on = on;
    }

    /// Whether `action` is allowed. Everything not on the page's list is allowed: saving a
    /// state, fast-forward, run-ahead, screenshots and video capture.
    pub fn allows(&self, action: Action) -> bool {
        if !self.on {
            return true;
        }
        !matches!(
            action,
            Action::Cheats
                | Action::Rewind
                | Action::Slowdown
                | Action::FrameAdvance
                | Action::LoadState
                | Action::Debugger
                | Action::Trace
                | Action::RamSearch
                | Action::Movies
                | Action::Scripting
        )
    }

    /// The bar's mark while the mode is on.
    pub fn mark(&self) -> Option<&'static str> {
        self.on.then_some("HC")
    }
}

/// The user agent section C asks for:
/// `EmulatorName/v1.0.0 (OSName 10.0) core_name/v0.5.0`. This is a pure builder; this slice
/// sends it nowhere.
pub fn user_agent(os_name: &str, os_version: &str, core: &str, core_version: &str) -> String {
    format!(
        "TendyEmu/{} ({os_name} {os_version}) {core}/v{core_version}",
        env!("CARGO_PKG_VERSION")
    )
}

/// The host's OS name for the optional second segment, in the page's spelling. The version is
/// left out: this build has no OS-version source, and the segment is optional as a whole.
fn os_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        other => other,
    }
}

/// The core's own name for the third segment: the page asks for the core, not the system's
/// short key (`nes` names a system, `tendynes` names the core that emulates it).
fn core_name(system: SystemKind) -> String {
    format!("tendy{}", system.key())
}

/// The user agent for a running core, with this build's version and the host OS.
pub fn user_agent_for(system: SystemKind) -> String {
    format!(
        "TendyEmu/{} ({}) {}/v{}",
        env!("CARGO_PKG_VERSION"),
        os_name(),
        core_name(system),
        env!("CARGO_PKG_VERSION"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_allows_everything() {
        let mode = Mode::new();
        assert!(!mode.on());
        for action in [
            Action::Cheats,
            Action::Rewind,
            Action::Slowdown,
            Action::FrameAdvance,
            Action::LoadState,
            Action::Debugger,
            Action::Trace,
            Action::RamSearch,
            Action::Movies,
            Action::Scripting,
        ] {
            assert!(mode.allows(action), "{action:?}");
        }
    }

    #[test]
    fn hardcore_refuses_every_blocked_action_and_keeps_saving_and_run_ahead() {
        let mut mode = Mode::new();
        mode.set(true);
        assert_eq!(mode.mark(), Some("HC"));
        for action in [
            Action::Cheats,
            Action::Rewind,
            Action::Slowdown,
            Action::FrameAdvance,
            Action::LoadState,
            Action::Debugger,
            Action::Trace,
            Action::RamSearch,
            Action::Movies,
            Action::Scripting,
        ] {
            assert!(!mode.allows(action), "{action:?}");
        }
        // Section B: states may be created; the page never lists fast-forward or run-ahead.
        assert!(mode.allows(Action::SaveState));
        assert_eq!(
            user_agent("Windows", "11", "nes", env!("CARGO_PKG_VERSION")),
            format!(
                "TendyEmu/{} (Windows 11) nes/v{}",
                env!("CARGO_PKG_VERSION"),
                env!("CARGO_PKG_VERSION")
            )
        );
    }

    #[test]
    fn the_running_user_agent_names_the_core_not_the_short_key() {
        let agent = user_agent_for(SystemKind::Nes);
        assert!(
            agent.starts_with(&format!("TendyEmu/{} (", env!("CARGO_PKG_VERSION"))),
            "{agent}"
        );
        assert!(agent.contains(") tendynes/v"), "{agent}");
        // The second segment is the OS, not the CPU the build was made for.
        assert!(!agent.contains(std::env::consts::ARCH), "{agent}");
    }
}
