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
/// `EmulatorName/<version> (OSName <version>) core_name/<version>`. This is a pure builder; this
/// slice sends it nowhere.
pub fn user_agent(os_name: &str, os_version: &str, core: &str, core_version: &str) -> String {
    format!(
        "TendyEmu/{} ({os_name} {os_version}) {core}/{core_version}",
        env!("CARGO_PKG_VERSION")
    )
}

/// The host's OS name for the second segment, in the page's spelling.
fn os_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        other => other,
    }
}

/// The host OS's version, the rest of the second segment. Windows is asked through
/// `RtlGetVersion`, which reports the real build number; `GetVersionExW` answers 6.2 unless the
/// executable carries a manifest naming its Windows versions.
#[cfg(windows)]
fn os_version() -> String {
    /// `RTL_OSVERSIONINFOW`, the structure `RtlGetVersion` fills.
    #[repr(C)]
    struct VersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        _platform: u32,
        _service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut VersionInfo) -> i32;
    }

    let mut info = VersionInfo {
        size: std::mem::size_of::<VersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        _platform: 0,
        _service_pack: [0; 128],
    };
    // SAFETY: `info` is a live RTL_OSVERSIONINFOW with its size field set, which is what the
    // function writes through its only argument; a non-zero status means it wrote nothing usable.
    if unsafe { RtlGetVersion(&mut info) } != 0 {
        return "unknown".to_string();
    }
    format!("{}.{}.{}", info.major, info.minor, info.build)
}

/// The host OS's version. A Linux kernel names its release in `/proc`.
#[cfg(target_os = "linux")]
fn os_version() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|release| !release.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// The host OS's version. macOS has no file to read here, so it reports the word the format
/// needs rather than a guess.
#[cfg(not(any(windows, target_os = "linux")))]
fn os_version() -> String {
    "unknown".to_string()
}

/// The core's own name for the third segment: the page asks for the core, not the system's
/// short key (`nes` names a system, `tendynes` names the core that emulates it).
fn core_name(system: SystemKind) -> String {
    format!("tendy{}", system.key())
}

/// The user agent for a running core, with this build's version, the host OS and its version.
pub fn user_agent_for(system: SystemKind) -> String {
    user_agent(
        os_name(),
        &os_version(),
        &core_name(system),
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
    }

    #[test]
    fn the_user_agent_names_the_build_the_host_and_the_core() {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            user_agent("Windows", "10.0.19045", "tendynes", "1.2.3"),
            format!("TendyEmu/{version} (Windows 10.0.19045) tendynes/1.2.3")
        );
        let agent = user_agent_for(SystemKind::Nes);
        assert!(
            agent.starts_with(&format!("TendyEmu/{version} (")),
            "{agent}"
        );
        // The second segment names the OS and its version (`Windows 10.0.22631`), never the
        // architecture the build was made for.
        #[cfg(windows)]
        {
            let segment = agent
                .split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .map(|(segment, _)| segment)
                .unwrap_or_default();
            assert!(
                segment.split(' ').count() == 2
                    && segment
                        .rsplit(' ')
                        .next()
                        .is_some_and(|word| word.starts_with(|ch: char| ch.is_ascii_digit())),
                "the OS segment carries its version: {segment:?}"
            );
        }
        assert!(!agent.contains(std::env::consts::ARCH), "{agent}");
        // The third segment names the core and its version, not the system's short key.
        assert!(agent.ends_with(&format!("tendynes/{version}")), "{agent}");
    }
}
