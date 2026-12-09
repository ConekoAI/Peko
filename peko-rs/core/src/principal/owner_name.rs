//! When a peko's owner changes their name, the peko is told (ADR-124).
//!
//! A peko's notes, memories and conversations name its owner as they were
//! called then. When the name changes (they sign in to PekoHub and take
//! its name, or choose another), the `<acting-for>` block of every run
//! that acts for the owner says so for [`NOTE_DAYS`] days, so the peko
//! reads the old name as the same person and uses the new one.
//!
//! Each peko notices on its own: `owner_name.json` in its Local tier keeps
//! the name it last saw and the names before it. The note carries a fixed
//! date, never a relative one, so its text stays the same from one turn to
//! the next and the tail re-sends it only when it appears or goes.

use std::path::Path;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// The file, in the peko's Local tier.
pub const FILE: &str = "owner_name.json";

/// How long after a change the note is shown.
pub const NOTE_DAYS: i64 = 30;

/// The most former names kept.
const KEPT: usize = 3;

/// What a peko knows of its owner's names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerNames {
    /// The name it last saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The names before it, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub former: Vec<Former>,
}

/// A name the owner went by until a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Former {
    pub name: String,
    /// The day this peko first saw the next name.
    pub until: NaiveDate,
}

impl OwnerNames {
    fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temp, path)
    }

    /// Take `current` as the owner's name on `today`: a different one
    /// moves the last to the former names. Returns whether anything changed.
    fn observe(&mut self, current: &str, today: NaiveDate) -> bool {
        match self.name.as_deref() {
            Some(name) if name == current => false,
            Some(name) => {
                let name = name.to_string();
                // Back to an earlier name: it is no longer a former one.
                self.former.retain(|f| f.name != current && f.name != name);
                self.former.insert(0, Former { name, until: today });
                self.former.truncate(KEPT);
                self.name = Some(current.to_string());
                true
            }
            None => {
                self.name = Some(current.to_string());
                true
            }
        }
    }

    /// The note for `today`, while a change is recent.
    #[must_use]
    pub fn note(&self, today: NaiveDate) -> Option<String> {
        let current = self.name.as_deref()?;
        let recent: Vec<&Former> = self
            .former
            .iter()
            .filter(|f| (today - f.until).num_days() < NOTE_DAYS)
            .collect();
        let latest = recent.first()?;
        let mut line = format!(
            "Your owner is now called \"{current}\"; until {} they were called \"{}\"",
            latest.until, latest.name
        );
        for earlier in &recent[1..] {
            line.push_str(&format!(
                ", and \"{}\" until {}",
                earlier.name, earlier.until
            ));
        }
        let names = recent
            .iter()
            .map(|f| format!("\"{}\"", f.name))
            .collect::<Vec<_>>()
            .join(" or ");
        line.push_str(&format!(
            ". Notes, memories and messages that call them {names} mean them; their \
             name is now \"{current}\".\n"
        ));
        Some(line)
    }
}

/// Note `current` as the owner's name in `local` (the peko's Local tier)
/// and give the note for `today`, if a change is recent. The placeholder
/// name of an unnamed local user is not a name.
#[must_use]
pub fn observe(local: &Path, current: &str, today: NaiveDate) -> Option<String> {
    let current = current.trim();
    if current.is_empty() || current == "local" {
        return None;
    }
    let path = local.join(FILE);
    let mut names = OwnerNames::load(&path);
    if names.observe(current, today) {
        if let Err(e) = names.save(&path) {
            tracing::warn!("could not record the owner's name: {e}");
        }
    }
    names.note(today)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    #[test]
    fn the_first_name_seen_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(observe(dir.path(), "rlsn", day(1)), None);
        assert_eq!(observe(dir.path(), "rlsn", day(2)), None);
    }

    #[test]
    fn a_new_name_is_noted_for_thirty_days_with_a_fixed_date() {
        let dir = tempfile::tempdir().unwrap();
        let _ = observe(dir.path(), "Alex", day(1));
        let first = observe(dir.path(), "Maya", day(2)).unwrap();
        assert_eq!(
            first,
            "Your owner is now called \"Maya\"; until 2026-12-02 they were called \"Alex\". \
             Notes, memories and messages that call them \"Alex\" mean them; their \
             name is now \"Maya\".\n"
        );
        // The same text on later turns: the tail sends it once.
        assert_eq!(
            observe(dir.path(), "Maya", day(20)).as_deref(),
            Some(&*first)
        );
        let last_day = day(2) + chrono::Duration::days(NOTE_DAYS - 1);
        assert!(observe(dir.path(), "Maya", last_day).is_some());
        assert_eq!(
            observe(dir.path(), "Maya", last_day.succ_opt().unwrap()),
            None
        );
    }

    #[test]
    fn two_changes_name_both_and_going_back_forgets_one() {
        let dir = tempfile::tempdir().unwrap();
        let _ = observe(dir.path(), "Alex", day(1));
        let _ = observe(dir.path(), "Sam", day(2));
        let note = observe(dir.path(), "Maya", day(3)).unwrap();
        assert!(note.starts_with(
            "Your owner is now called \"Maya\"; until 2026-12-03 they were called \"Sam\", \
             and \"Alex\" until 2026-12-02."
        ));
        assert!(note.contains("call them \"Sam\" or \"Alex\" mean them"));

        let back = observe(dir.path(), "Alex", day(4)).unwrap();
        assert!(back.contains("until 2026-12-04 they were called \"Maya\", and \"Sam\""));
        assert!(!back.contains("\"Alex\" until"));
    }

    #[test]
    fn the_unnamed_placeholder_is_not_a_name() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(observe(dir.path(), "local", day(1)), None);
        assert_eq!(observe(dir.path(), "Maya", day(2)), None);
        let names = OwnerNames::load(&dir.path().join(FILE));
        assert_eq!(names.name.as_deref(), Some("Maya"));
        assert!(names.former.is_empty());
    }
}
