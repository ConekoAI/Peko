//! When a peko's handle or name changes, it is told (ADR-142 D5, D7).
//!
//! Its notes, memories, conversations and the people and pekos it knows
//! use what it was called then. `former_names.json` in its Local tier
//! keeps the handles and the display names it went by and the day each
//! ended (at most [`KEPT`] of each); for [`NOTE_DAYS`] days after a
//! change its identity section says so. The note carries fixed dates,
//! never a relative one, so its text stays the same from one turn to the
//! next and the prompt tail re-sends it only when it appears or goes.

use std::path::Path;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// The file, in the peko's Local tier.
pub const FILE: &str = "former_names.json";

/// How long after a rename the note is shown.
pub const NOTE_DAYS: i64 = 30;

/// The most former names kept.
const KEPT: usize = 3;

/// What a peko went by before, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormerNames {
    /// Handles (the `name` in `peko.toml`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub former: Vec<Former>,
    /// Display names (`[identity] display_name`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub display: Vec<Former>,
}

/// A name the peko went by until a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Former {
    pub name: String,
    /// The day it was renamed.
    pub until: NaiveDate,
}

impl FormerNames {
    #[must_use]
    pub fn load(local: &Path) -> Self {
        std::fs::read(local.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, local: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(local)?;
        let path = local.join(FILE);
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temp, path)
    }
}

fn push(list: &mut Vec<Former>, old: &str, new: &str, day: NaiveDate) {
    // Going back to a former name drops it from the list.
    list.retain(|f| f.name != old && f.name != new);
    list.insert(
        0,
        Former {
            name: old.to_string(),
            until: day,
        },
    );
    list.truncate(KEPT);
}

/// The peko in `local` had its handle changed from `old` to `new` on `day`.
pub fn record(local: &Path, old: &str, new: &str, day: NaiveDate) -> std::io::Result<()> {
    let mut names = FormerNames::load(local);
    push(&mut names.former, old, new, day);
    names.save(local)
}

/// The peko in `local` was called `old` until `day`, and is `new` now.
pub fn record_display(local: &Path, old: &str, new: &str, day: NaiveDate) -> std::io::Result<()> {
    let mut names = FormerNames::load(local);
    push(&mut names.display, old, new, day);
    names.save(local)
}

/// The most recent of `list` and those before it, while it is recent.
fn recent(list: &[Former], today: NaiveDate) -> Option<(&Former, String)> {
    let last = list.first()?;
    if (today - last.until).num_days() >= NOTE_DAYS {
        return None;
    }
    let earlier: Vec<&str> = list[1..].iter().map(|f| f.name.as_str()).collect();
    let before = if earlier.is_empty() {
        String::new()
    } else {
        format!(" Before that it was {}.", quoted(&earlier))
    };
    Some((last, before))
}

/// What the peko with handle `handle` and display name `display` is
/// told on `today`, while a change is recent.
#[must_use]
pub fn note(local: &Path, handle: &str, display: Option<&str>, today: NaiveDate) -> Option<String> {
    let names = FormerNames::load(local);
    let mut lines = Vec::new();
    if let Some((last, before)) = recent(&names.display, today) {
        let now = display.unwrap_or(handle);
        lines.push(format!(
            "Your name is `{now}`. Until {} it was `{}`: people may still call you that, and \
             older notes, memories and conversations use it.{before}",
            last.until.format("%Y-%m-%d"),
            last.name,
        ));
    }
    if let Some((last, before)) = recent(&names.former, today) {
        lines.push(format!(
            "Your handle is `{handle}`. Until {} it was `{}`: people and pekos may still \
             address you by it, and older notes, memories and conversations use it, along with \
             folder paths under the old handle.{before}",
            last.until.format("%Y-%m-%d"),
            last.name,
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn quoted(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Renders [`note`] into the `identity` section for the peko whose
/// workspace the run is in.
#[derive(Debug, Default)]
pub struct FormerNamePromptHandler;

#[async_trait::async_trait]
impl crate::tools::prompt_sections::PromptSectionProvider for FormerNamePromptHandler {
    fn section(&self) -> &'static str {
        "identity"
    }

    fn priority(&self) -> i32 {
        // After the identity itself (100), before whom the run acts for.
        150
    }

    async fn render(
        &self,
        input: &crate::tools::prompt_sections::PromptSectionInput,
    ) -> Option<String> {
        if input.workspace.as_os_str().is_empty() {
            return None;
        }
        let peko = input.workspace.file_name()?.to_string_lossy().to_string();
        let local = crate::common::paths::PathResolver::new()
            .principal_layout(&peko)
            .local
            .root;
        let display =
            std::fs::read_to_string(crate::common::paths::peko_config_path(&input.workspace))
                .ok()
                .and_then(|text| text.parse::<toml::Table>().ok())
                .and_then(|table| {
                    table
                        .get("identity")?
                        .get("display_name")?
                        .as_str()
                        .map(|name| name.trim().to_string())
                })
                .filter(|name| !name.is_empty());
        note(
            &local,
            &peko,
            display.as_deref(),
            chrono::Utc::now().date_naive(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_rename_is_told_for_thirty_days_with_fixed_dates() {
        let dir = tempfile::tempdir().unwrap();
        assert!(note(dir.path(), "ada", None, day("2026-12-04")).is_none());
        record(dir.path(), "test2", "ada", day("2026-12-04")).unwrap();
        let told = note(dir.path(), "ada", None, day("2026-12-10")).unwrap();
        assert!(
            told.starts_with("Your handle is `ada`. Until 2026-12-04 it was `test2`"),
            "{told}"
        );
        assert_eq!(
            note(dir.path(), "ada", None, day("2026-12-20")).as_deref(),
            Some(told.as_str())
        );
        assert!(note(dir.path(), "ada", None, day("2027-01-03")).is_none());
    }

    #[test]
    fn former_names_are_kept_newest_first_and_a_return_drops_one() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "a", "b", day("2026-01-01")).unwrap();
        record(dir.path(), "b", "c", day("2026-02-01")).unwrap();
        record(dir.path(), "c", "d", day("2026-03-01")).unwrap();
        record(dir.path(), "d", "e", day("2026-04-01")).unwrap();
        let names: Vec<String> = FormerNames::load(dir.path())
            .former
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, ["d", "c", "b"]);
        // Back to `c`: it is the name again, not a former one.
        record(dir.path(), "e", "c", day("2026-04-02")).unwrap();
        let names: Vec<String> = FormerNames::load(dir.path())
            .former
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, ["e", "d", "b"]);
        let told = note(dir.path(), "c", None, day("2026-04-03")).unwrap();
        assert!(told.contains("Before that it was `d`, `b`."), "{told}");
    }

    #[test]
    fn a_new_display_name_is_told_beside_a_new_handle() {
        let dir = tempfile::tempdir().unwrap();
        record_display(dir.path(), "Ada", "Ada Lovelace", day("2026-12-04")).unwrap();
        let told = note(dir.path(), "ada", Some("Ada Lovelace"), day("2026-12-05")).unwrap();
        assert_eq!(
            told,
            "Your name is `Ada Lovelace`. Until 2026-12-04 it was `Ada`: people may still call \
             you that, and older notes, memories and conversations use it."
        );
        record(dir.path(), "ada", "lovelace", day("2026-12-06")).unwrap();
        let told = note(
            dir.path(),
            "lovelace",
            Some("Ada Lovelace"),
            day("2026-12-07"),
        )
        .unwrap();
        let lines: Vec<&str> = told.lines().collect();
        assert_eq!(lines.len(), 2, "{told}");
        assert!(lines[1].starts_with("Your handle is `lovelace`. Until 2026-12-06 it was `ada`"));
        // Each change is told for its own thirty days.
        let told = note(
            dir.path(),
            "lovelace",
            Some("Ada Lovelace"),
            day("2027-01-04"),
        )
        .unwrap();
        assert!(told.starts_with("Your handle is"), "{told}");
    }
}
