//! The local achievement-set file: a small documented text format, no new parser crate.
//!
//! A set is read from `<config>/achievements/<game hash>.txt`, one file per game. The format:
//!
//! ```text
//! # a comment takes the rest of a line; blank lines are ignored
//! achievement 001                 # the service's achievement id
//! title: First Steps
//! description: Reach the door on the first level
//! points: 5
//! core:                           # every condition in the core group must be true
//!   0xH075A=1
//!   0xH075B>=5.3.                 # hit target 3
//! alt:                            # any one alt group may pass
//!   0xH075C=2
//! ```
//!
//! Condition lines are the public condition syntax (`ra::logic`); the set file is only the
//! wrapping the service's own per-achievement data would fill. Unlocks are stored separately, by
//! id, so editing a set never loses a player's earned achievements.

use super::logic::Condition;

/// A whole achievement set for one game.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Set {
    pub achievements: Vec<Achievement>,
}

/// One achievement and its groups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Achievement {
    pub id: String,
    pub title: String,
    pub description: String,
    pub points: u32,
    /// The core group.
    pub core: Group,
    /// The alternative groups; an empty list means the core group alone decides.
    pub alts: Vec<Group>,
}

/// One group of conditions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub conditions: Vec<Condition>,
}

impl Group {
    /// The condition's index in this group, for the hit-count store.
    pub fn len(&self) -> usize {
        self.conditions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }
}

impl Set {
    /// Reads a set, one achievement after another. `Err` names the line and the reason.
    pub fn parse(text: &str) -> Result<Set, String> {
        let mut set = Set::default();
        let mut current: Option<Achievement> = None;
        let mut group: Option<GroupKind> = None;
        for (number, raw) in text.lines().enumerate() {
            // A `#` starts a comment anywhere on the line; a line may also be a comment alone.
            let line = raw.split_once('#').map_or(raw, |(before, _)| before).trim();
            let at = number + 1;
            if line.is_empty() {
                continue;
            }
            if let Some(id) = line.strip_prefix("achievement ") {
                if let Some(achievement) = current.take() {
                    set.achievements.push(finish(achievement, at)?);
                }
                current = Some(Achievement {
                    id: id.trim().to_string(),
                    title: String::new(),
                    description: String::new(),
                    points: 0,
                    core: Group::default(),
                    alts: Vec::new(),
                });
                group = None;
                continue;
            }
            let Some(achievement) = current.as_mut() else {
                return Err(format!("line {at}: expected `achievement <id>` first"));
            };
            if line == "core:" {
                group = Some(GroupKind::Core);
                continue;
            }
            if line == "alt:" {
                achievement.alts.push(Group::default());
                group = Some(GroupKind::Alt);
                continue;
            }
            if let Some(value) = line.strip_prefix("title:") {
                achievement.title = value.trim().to_string();
                continue;
            }
            if let Some(value) = line.strip_prefix("description:") {
                achievement.description = value.trim().to_string();
                continue;
            }
            if let Some(value) = line.strip_prefix("points:") {
                achievement.points = value
                    .trim()
                    .parse()
                    .map_err(|_| format!("line {at}: not a point value: {}", value.trim()))?;
                continue;
            }
            let condition = Condition::parse(line).map_err(|why| format!("line {at}: {why}"))?;
            match group {
                Some(GroupKind::Core) => achievement.core.conditions.push(condition),
                Some(GroupKind::Alt) => achievement
                    .alts
                    .last_mut()
                    .expect("an alt group exists after `alt:`")
                    .conditions
                    .push(condition),
                None => return Err(format!("line {at}: a condition needs `core:` or `alt:`")),
            }
        }
        if let Some(achievement) = current {
            let at = text.lines().count();
            set.achievements.push(finish(achievement, at)?);
        }
        Ok(set)
    }
}

/// Which group the conditions after `core:`/`alt:` belong to.
#[derive(Clone, Copy)]
enum GroupKind {
    Core,
    Alt,
}

/// Fills an achievement's defaults and refuses one with no id or no core conditions.
fn finish(mut achievement: Achievement, at: usize) -> Result<Achievement, String> {
    if achievement.id.is_empty() {
        return Err(format!("line {at}: an achievement needs an id"));
    }
    if achievement.title.is_empty() {
        achievement.title = format!("Achievement {}", achievement.id);
    }
    if achievement.core.is_empty() && achievement.alts.is_empty() {
        return Err(format!(
            "line {at}: achievement {} has no conditions",
            achievement.id
        ));
    }
    Ok(achievement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra::logic::{Flag, Op};

    const SAMPLE: &str = "\
# one achievement, one hit target
achievement 001
title: First Steps
description: Reach the door on the first level
points: 5
core:
  0xH075A=1
  0xH075B>=5.3.
alt:
  T:0xH075C=2
";

    #[test]
    fn the_documented_sample_parses() {
        let set = Set::parse(SAMPLE).unwrap();
        assert_eq!(set.achievements.len(), 1);
        let achievement = &set.achievements[0];
        assert_eq!(achievement.id, "001");
        assert_eq!(achievement.title, "First Steps");
        assert_eq!(achievement.description, "Reach the door on the first level");
        assert_eq!(achievement.points, 5);
        assert_eq!(achievement.core.conditions.len(), 2);
        assert_eq!(achievement.core.conditions[1].hits, 3);
        assert_eq!(achievement.core.conditions[1].op, Op::Ge);
        assert_eq!(achievement.alts.len(), 1);
        assert_eq!(achievement.alts[0].conditions[0].flag, Flag::Trigger);
    }

    #[test]
    fn an_inline_comment_is_stripped() {
        let set = Set::parse(
            "achievement 001  # the service's id\npoints: 5  # a value\ncore:  # the core group\n  0xH075A=1  # a condition\n",
        )
        .unwrap();
        let achievement = &set.achievements[0];
        assert_eq!(achievement.id, "001");
        assert_eq!(achievement.points, 5);
        assert_eq!(achievement.core.conditions.len(), 1);
    }

    #[test]
    fn a_missing_title_gets_a_plain_one() {
        let set = Set::parse("achievement 7\ncore:\n  0xH1234=1\n").unwrap();
        assert_eq!(set.achievements[0].title, "Achievement 7");
    }

    #[test]
    fn a_mistake_names_its_line() {
        let error = Set::parse("achievement 1\ncore:\n  nonsense\n").unwrap_err();
        assert!(error.starts_with("line 3:"), "{error}");
    }

    #[test]
    fn an_achievement_needs_conditions() {
        let error = Set::parse("achievement 1\ntitle: Empty\n").unwrap_err();
        assert!(error.contains("no conditions"), "{error}");
    }
}
