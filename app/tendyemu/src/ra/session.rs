//! One game's achievement session: the frame-by-frame evaluation, the hit-count store and the
//! local unlock file.
//!
//! The evaluation order follows the public flag documentation:
//! - PauseIf first, in order; the first true PauseIf stops the group
//!   (<https://docs.retroachievements.org/developer-docs/flags/pauseif.html>).
//! - ResetIf then resets every hit count in the achievement and keeps it from triggering
//!   (<https://docs.retroachievements.org/developer-docs/flags/resetif.html>).
//! - AddSource/SubSource build the value that the next condition compares
//!   (<https://docs.retroachievements.org/developer-docs/flags/addsource.html>).
//! - AddHits/SubHits pass hits to the next condition
//!   (<https://docs.retroachievements.org/developer-docs/flags/addhits-subhits.html>).
//! - A hit target latches: once met, the condition stays true until a reset
//!   (<https://docs.retroachievements.org/developer-docs/hit-counts.html>).
//! - Measured reports current/target progress, Trigger marks the condition expected to fire last
//!   and makes the achievement Primed while the rest is true
//!   (<https://docs.retroachievements.org/developer-docs/flags/measured.html>,
//!   <https://docs.retroachievements.org/developer-docs/flags/trigger.html>).
//! - Alt groups: the core group and any one alt group must pass
//!   (<https://docs.retroachievements.org/developer-docs/alt-groups.html>).

use std::fs;
use std::io;
use std::path::Path;

use tendy_core::SystemKind;

use super::logic::{Condition, Flag, Operand};
use super::memory::{History, MemRef, Reader};
use super::set::{Achievement, Group, Set};
use crate::battery;

/// What an achievement looks like to the list and the unlock popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub id: String,
    pub title: String,
    pub description: String,
    pub points: u32,
    pub unlocked: bool,
    pub primed: bool,
    /// Measured progress, `(current, target)`.
    pub progress: Option<(i64, i64)>,
}

/// One achievement that just triggered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unlock {
    pub id: String,
    pub title: String,
    pub points: u32,
}

/// The running achievement session for one game.
pub struct Session {
    pub system: SystemKind,
    pub hash: [u8; 16],
    pub set: Set,
    /// Hit counts, `[achievement][group][condition]`; group 0 is the core group.
    hits: Vec<Vec<Vec<u32>>>,
    unlocked: Vec<bool>,
    primed: Vec<bool>,
    measured: Vec<Option<(i64, i64)>>,
    history: History,
}

impl Session {
    /// A fresh session. `unlocked` holds the ids the local unlock file already has.
    pub fn new(system: SystemKind, hash: [u8; 16], set: Set, unlocked: &[String]) -> Session {
        let count = set.achievements.len();
        let hits = set
            .achievements
            .iter()
            .map(|achievement| {
                let mut groups = vec![vec![0u32; achievement.core.conditions.len()]];
                for alt in &achievement.alts {
                    groups.push(vec![0u32; alt.conditions.len()]);
                }
                groups
            })
            .collect();
        let known = |id: &str| unlocked.iter().any(|earned| earned == id);
        let flags = set
            .achievements
            .iter()
            .map(|achievement| known(&achievement.id))
            .collect();
        Session {
            system,
            hash,
            set,
            hits,
            unlocked: flags,
            primed: vec![false; count],
            measured: vec![None; count],
            history: History::default(),
        }
    }

    fn mask(&self) -> u32 {
        super::address_mask(self.system)
    }

    /// Evaluates every achievement that has not unlocked yet, one frame. Returns what triggered.
    ///
    /// An achievement triggers once: after that it is not evaluated again, as on the service.
    pub fn update(&mut self, reader: &mut dyn Reader) -> Vec<Unlock> {
        self.history.advance();
        let mask = self.mask();
        let mut unlocks = Vec::new();
        for index in 0..self.set.achievements.len() {
            if self.unlocked[index] {
                self.primed[index] = false;
                continue;
            }
            let mut eval = Eval {
                reader,
                history: &mut self.history,
                mask,
            };
            let outcome = evaluate(
                &self.set.achievements[index],
                &mut self.hits[index],
                &mut eval,
            );
            self.primed[index] = outcome.primed;
            self.measured[index] = outcome.measured;
            if outcome.triggered {
                self.unlocked[index] = true;
                self.primed[index] = false;
                let achievement = &self.set.achievements[index];
                unlocks.push(Unlock {
                    id: achievement.id.clone(),
                    title: achievement.title.clone(),
                    points: achievement.points,
                });
            }
        }
        unlocks
    }

    /// The ids of every achievement that has unlocked, in set order.
    pub fn unlocked_ids(&self) -> Vec<String> {
        self.set
            .achievements
            .iter()
            .zip(&self.unlocked)
            .filter(|(_, unlocked)| **unlocked)
            .map(|(achievement, _)| achievement.id.clone())
            .collect()
    }

    /// Whether any achievement is Primed, for the bar's `TRIG` mark.
    pub fn primed(&self) -> bool {
        self.primed.iter().any(|primed| *primed)
    }

    /// The list's rows.
    pub fn lines(&self) -> Vec<Line> {
        self.set
            .achievements
            .iter()
            .enumerate()
            .map(|(index, achievement)| Line {
                id: achievement.id.clone(),
                title: achievement.title.clone(),
                description: achievement.description.clone(),
                points: achievement.points,
                unlocked: self.unlocked[index],
                primed: self.primed[index],
                progress: self.measured[index],
            })
            .collect()
    }

    /// Drops every hit count, as a reset does (hit-counts page: "When the emulator is reset, all
    /// hits are immediately zeroed out"). Unlocks stay earned.
    pub fn reset_hits(&mut self) {
        for groups in &mut self.hits {
            for hits in groups {
                hits.fill(0);
            }
        }
        self.primed.fill(false);
        self.history = History::default();
    }

    /// The hit counts as the save state's own trailing section. The core's blob ends where its
    /// container says it does, so this rides after it and an older state without it still loads.
    pub fn state_bytes(&self) -> Vec<u8> {
        let mut out = b"RACH1\n".to_vec();
        for (index, achievement) in self.set.achievements.iter().enumerate() {
            for (group, hits) in self.hits[index].iter().enumerate() {
                for (condition, count) in hits.iter().enumerate() {
                    if *count > 0 {
                        out.extend_from_slice(
                            format!("{}\t{group}\t{condition}\t{count}\n", achievement.id)
                                .as_bytes(),
                        );
                    }
                }
            }
        }
        out
    }

    /// Restores the hit counts a state carried. A missing or unreadable section leaves the
    /// session as it was: hits are debugging data, never a reason to refuse a load.
    pub fn restore_state(&mut self, bytes: &[u8]) {
        let Some(text) = bytes.strip_prefix(b"RACH1\n") else {
            return;
        };
        let Ok(text) = std::str::from_utf8(text) else {
            return;
        };
        // A state replaces the counts it was saved with, not only the rows it carries: the
        // section writes non-zero counts alone, so a count that was 0 at save time would
        // otherwise keep its later value. Zero first, then apply the saved rows.
        for groups in &mut self.hits {
            for hits in groups {
                hits.fill(0);
            }
        }
        for line in text.lines() {
            let mut fields = line.split('\t');
            let (Some(id), Some(group), Some(condition), Some(count)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (Ok(group), Ok(condition), Ok(count)) = (
                group.parse::<usize>(),
                condition.parse::<usize>(),
                count.parse::<u32>(),
            ) else {
                continue;
            };
            let Some(index) = self
                .set
                .achievements
                .iter()
                .position(|achievement| achievement.id == id)
            else {
                continue;
            };
            if let Some(hits) = self
                .hits
                .get_mut(index)
                .and_then(|groups| groups.get_mut(group))
                .and_then(|hits| hits.get_mut(condition))
            {
                *hits = count;
            }
        }
    }
}

/// The bytes of a state file after the container's own blob.
pub fn trailer(state: &[u8], blob_len: usize) -> &[u8] {
    state.get(blob_len..).unwrap_or_default()
}

/// The unlock file: one achievement id per line, next to the set.
pub fn load_unlocked(dir: &Path, hash: &str) -> Vec<String> {
    fs::read_to_string(dir.join(format!("{hash}.earned")))
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Writes the unlock file. A failed write is the caller's notice, not a lost unlock: the caller
/// keeps its in-memory list and tries again on the next unlock.
pub fn save_unlocked(dir: &Path, hash: &str, ids: &[String]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut text = String::from("# achievements earned locally, one id per line\n");
    for id in ids {
        text.push_str(id);
        text.push('\n');
    }
    // The same temporary-then-rename path the battery and the states use, so a crash or a full
    // disk cannot leave this game's earned list empty (a lost line costs an unlock).
    battery::write_atomic(&dir.join(format!("{hash}.earned")), text.as_bytes())
}

/// Reads a set file: `<dir>/<hash>.txt`.
pub fn load_set(dir: &Path, hash: &str) -> Option<Result<Set, String>> {
    let text = fs::read_to_string(dir.join(format!("{hash}.txt"))).ok()?;
    Some(Set::parse(&text))
}

/// The frame's evaluation context.
struct Eval<'a> {
    reader: &'a mut dyn Reader,
    history: &'a mut History,
    mask: u32,
}

impl Eval<'_> {
    fn value(&mut self, operand: Operand) -> Option<i64> {
        match operand {
            Operand::Memory(MemRef {
                addr,
                size,
                modifiers,
            }) => self.history.read(
                self.reader,
                MemRef {
                    addr: addr & self.mask,
                    size,
                    modifiers,
                },
            ),
            Operand::Value(value) => Some(value),
        }
    }

    /// A condition's comparison.
    fn condition(&mut self, condition: &Condition) -> Option<bool> {
        let left = self.value(condition.left)?;
        let right = match condition.right {
            Some(right) => self.value(right)?,
            None => 0,
        };
        Some(condition.op.compare(left, right))
    }

    /// A source condition's own arithmetic value.
    fn source(&mut self, condition: &Condition) -> Option<i64> {
        let left = self.value(condition.left)?;
        let right = match condition.right {
            Some(right) => self.value(right)?,
            None => 0,
        };
        Some(condition.op.arithmetic(left, right))
    }
}

/// One group's result.
#[derive(Default)]
struct Outcome {
    /// Every non-Trigger condition passed.
    true_: bool,
    /// Every Trigger condition passed (true when there are none).
    trigger_true: bool,
    has_trigger: bool,
    primed: bool,
    measured: Option<(i64, i64)>,
}

/// What one achievement's frame decided.
struct AchievementOutcome {
    triggered: bool,
    primed: bool,
    measured: Option<(i64, i64)>,
}

/// Evaluates one achievement for one frame.
fn evaluate(
    achievement: &Achievement,
    hits: &mut [Vec<u32>],
    eval: &mut Eval,
) -> AchievementOutcome {
    // Pause first: it freezes a group's hit counts.
    let mut paused = vec![false; hits.len()];
    for (group_index, group) in groups(achievement).enumerate() {
        for (index, condition) in group.conditions.iter().enumerate() {
            if condition.flag != Flag::PauseIf {
                continue;
            }
            let true_now = eval.condition(condition).unwrap_or(false);
            if hit_met(&mut hits[group_index][index], condition.hits, true_now) {
                paused[group_index] = true;
                break;
            }
        }
    }

    // Reset next: only a group that is not paused processes its ResetIf conditions.
    let mut reset = false;
    for (group_index, group) in groups(achievement).enumerate() {
        if paused[group_index] {
            continue;
        }
        for (index, condition) in group.conditions.iter().enumerate() {
            if condition.flag != Flag::ResetIf {
                continue;
            }
            let true_now = eval.condition(condition).unwrap_or(false);
            if hit_met(&mut hits[group_index][index], condition.hits, true_now) {
                reset = true;
            }
        }
    }
    if reset {
        for group in hits.iter_mut() {
            for count in group.iter_mut() {
                *count = 0;
            }
        }
    }

    // Then the value conditions.
    let mut outcomes: Vec<Outcome> = Vec::with_capacity(hits.len());
    for (group_index, group) in groups(achievement).enumerate() {
        let mut outcome = Outcome {
            true_: !reset,
            trigger_true: true,
            ..Outcome::default()
        };
        if !paused[group_index] {
            evaluate_values(group, &mut hits[group_index], eval, &mut outcome);
        } else {
            // A paused group is not satisfied this frame and does not collect hits.
            outcome.true_ = false;
        }
        outcome.true_ &= !reset;
        outcome.trigger_true &= !reset;
        outcome.primed = outcome.has_trigger && outcome.true_ && !outcome.trigger_true;
        outcomes.push(outcome);
    }

    let core = &outcomes[0];
    let alternatives = outcomes.len() > 1;
    let alt_true = outcomes[1..].iter().any(|outcome| outcome.true_);
    let alternatives_pass = !alternatives || alt_true;
    let core_pass = core.true_ && core.trigger_true;
    let triggered = core_pass && alternatives_pass;
    let primed = core.primed && alternatives_pass;
    AchievementOutcome {
        triggered,
        primed,
        measured: core.measured,
    }
}

/// A group's value-condition pass: sources, hits and comparisons, in condition order.
fn evaluate_values(group: &Group, counts: &mut [u32], eval: &mut Eval, outcome: &mut Outcome) {
    let mut accumulator = 0i64;
    let mut pending_hits = 0i64;
    let mut measured_if = true;
    for (index, condition) in group.conditions.iter().enumerate() {
        match condition.flag {
            Flag::PauseIf | Flag::ResetIf => continue,
            Flag::AddSource | Flag::SubSource => {
                if let Some(value) = eval.source(condition) {
                    if condition.flag == Flag::AddSource {
                        accumulator = accumulator.wrapping_add(value);
                    } else {
                        accumulator = accumulator.wrapping_sub(value);
                    }
                } else {
                    outcome.true_ = false;
                }
                continue;
            }
            Flag::AddHits | Flag::SubHits => {
                if eval.condition(condition).unwrap_or(false) {
                    pending_hits += match condition.flag {
                        Flag::AddHits => 1,
                        _ => -1,
                    };
                }
                continue;
            }
            Flag::MeasuredIf => {
                if !eval.condition(condition).unwrap_or(false) {
                    measured_if = false;
                }
                continue;
            }
            _ => {}
        }
        let left = match eval.value(condition.left) {
            Some(value) => value.wrapping_add(accumulator),
            None => {
                outcome.true_ = false;
                accumulator = 0;
                pending_hits = 0;
                continue;
            }
        };
        accumulator = 0;
        let right = match condition.right {
            Some(right) => eval.value(right).unwrap_or(0),
            None => 0,
        };
        let true_now = condition.op.compare(left, right);
        let count = &mut counts[index];
        if pending_hits > 0 {
            *count = count.saturating_add(u32::try_from(pending_hits).unwrap_or(u32::MAX));
        } else if pending_hits < 0 {
            *count = count.saturating_sub(u32::try_from(-pending_hits).unwrap_or(u32::MAX));
        }
        pending_hits = 0;
        let met = hit_met(count, condition.hits, true_now);
        if condition.flag == Flag::Trigger {
            outcome.has_trigger = true;
            if !met {
                outcome.trigger_true = false;
            }
        } else if !met {
            outcome.true_ = false;
        }
        if matches!(condition.flag, Flag::Measured | Flag::MeasuredPercent)
            && measured_if
            && outcome.measured.is_none()
        {
            outcome.measured = measured_value(condition, *count, left, right);
        }
    }
}

/// The Measured progress of one condition: hits when it has a hit target, else the compared
/// value against the condition's right-hand value.
fn measured_value(condition: &Condition, hits: u32, left: i64, right: i64) -> Option<(i64, i64)> {
    let (current, target) = if condition.hits > 0 {
        (i64::from(hits), i64::from(condition.hits))
    } else {
        (left, right)
    };
    if target <= 0 {
        return None;
    }
    Some(if condition.flag == Flag::MeasuredPercent {
        (current.saturating_mul(100) / target, 100)
    } else {
        (current, target)
    })
}

/// A condition's hit rule: no target means the value decides; a target latches once met.
fn hit_met(count: &mut u32, target: u32, true_now: bool) -> bool {
    if target == 0 {
        return true_now;
    }
    if *count >= target {
        return true;
    }
    if true_now {
        *count = count.saturating_add(1).min(target);
    }
    *count >= target
}

/// The achievement's groups, core first.
fn groups(achievement: &Achievement) -> impl Iterator<Item = &Group> {
    std::iter::once(&achievement.core).chain(achievement.alts.iter())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra::set::Set;

    /// A tiny memory the fake Reader answers from.
    struct Memory(Vec<u8>);

    impl Reader for Memory {
        fn byte(&mut self, addr: u32) -> Option<u8> {
            self.0.get(addr as usize).copied()
        }
    }

    fn session(conditions: &str, memory: Vec<u8>) -> (Session, Memory) {
        let set = Set::parse(&format!("achievement 1\ncore:\n{conditions}")).unwrap();
        let session = Session::new(SystemKind::Nes, [0u8; 16], set, &[]);
        (session, Memory(memory))
    }

    #[test]
    fn a_true_condition_triggers_once() {
        let (mut session, mut memory) = session("  0xH0010=7\n", vec![0; 0x20]);
        memory.0[0x10] = 7;
        let first = session.update(&mut memory);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, "1");
        assert!(session.update(&mut memory).is_empty());
        assert_eq!(session.unlocked_ids(), vec!["1".to_string()]);
    }

    #[test]
    fn a_false_condition_does_not_trigger() {
        let (mut session, mut memory) = session("  0xH0010=7\n", vec![0; 0x20]);
        assert!(session.update(&mut memory).is_empty());
    }

    #[test]
    fn a_hit_target_needs_that_many_frames() {
        let (mut session, mut memory) = session("  0xH0010=1.3.\n", vec![0; 0x20]);
        memory.0[0x10] = 1;
        assert!(session.update(&mut memory).is_empty());
        assert!(session.update(&mut memory).is_empty());
        assert_eq!(session.update(&mut memory).len(), 1);
    }

    #[test]
    fn reset_if_clears_the_hit_count() {
        let (mut session, mut memory) = session("  0xH0010=1.5.\n  R:0xH0011=1\n", vec![0; 0x20]);
        memory.0[0x10] = 1;
        memory.0[0x11] = 1;
        assert!(session.update(&mut memory).is_empty());
        memory.0[0x11] = 0;
        for _ in 0..3 {
            assert!(session.update(&mut memory).is_empty());
        }
        assert_eq!(session.update(&mut memory).len(), 1);
    }

    #[test]
    fn pause_if_stops_the_hit_count_without_clearing_it() {
        let (mut session, mut memory) = session("  0xH0010=1.3.\n  P:0xH0011=1\n", vec![0; 0x20]);
        memory.0[0x10] = 1;
        memory.0[0x11] = 1;
        for _ in 0..10 {
            assert!(session.update(&mut memory).is_empty());
        }
        memory.0[0x11] = 0;
        assert!(session.update(&mut memory).is_empty());
        assert!(session.update(&mut memory).is_empty());
        assert_eq!(session.update(&mut memory).len(), 1);
    }

    #[test]
    fn add_source_sums_into_the_next_condition() {
        let (mut session, mut memory) = session("  A:0xH0010\n  0xH0011=5\n", vec![0; 0x20]);
        memory.0[0x10] = 2;
        memory.0[0x11] = 3;
        assert_eq!(session.update(&mut memory).len(), 1);
    }

    #[test]
    fn an_alt_group_is_an_or() {
        let set = Set::parse("achievement 1\ncore:\n  0xH0010=1\nalt:\n  0xH0011=2\n").unwrap();
        let mut session = Session::new(SystemKind::Nes, [0u8; 16], set, &[]);
        let mut memory = Memory(vec![0; 0x20]);
        memory.0[0x10] = 1;
        assert!(session.update(&mut memory).is_empty());
        memory.0[0x11] = 2;
        assert_eq!(session.update(&mut memory).len(), 1);
    }

    #[test]
    fn measured_reports_progress() {
        let (mut session, mut memory) = session("  M:0xH0010=10\n", vec![0; 0x20]);
        memory.0[0x10] = 4;
        assert!(session.update(&mut memory).is_empty());
        assert_eq!(session.lines()[0].progress, Some((4, 10)));
        memory.0[0x10] = 10;
        assert_eq!(session.update(&mut memory).len(), 1);
    }

    #[test]
    fn the_trigger_flag_primes_while_the_rest_is_true() {
        let (mut session, mut memory) = session("  0xH0012=0\n  T:0xH0011=1\n", vec![0; 0x20]);
        assert!(session.update(&mut memory).is_empty());
        assert!(session.primed());
        memory.0[0x11] = 1;
        let unlocks = session.update(&mut memory);
        assert_eq!(unlocks.len(), 1);
        assert!(!session.primed());
    }

    #[test]
    fn the_hit_counts_round_trip_through_a_state_section() {
        let (mut session, mut memory) = session("  0xH0010=1.5.\n", vec![0; 0x20]);
        memory.0[0x10] = 1;
        session.update(&mut memory);
        session.update(&mut memory);
        let bytes = session.state_bytes();
        let set = Set::parse("achievement 1\ncore:\n  0xH0010=1.5.\n").unwrap();
        let mut restored = Session::new(SystemKind::Nes, [0u8; 16], set, &[]);
        restored.restore_state(&bytes);
        for _ in 0..2 {
            assert!(restored.update(&mut memory).is_empty());
        }
        assert_eq!(restored.update(&mut memory).len(), 1);
    }

    #[test]
    fn the_unlock_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("tendy-ra-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save_unlocked(&dir, "abc", &["1".to_string(), "2".to_string()]).unwrap();
        assert_eq!(
            load_unlocked(&dir, "abc"),
            vec!["1".to_string(), "2".to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
