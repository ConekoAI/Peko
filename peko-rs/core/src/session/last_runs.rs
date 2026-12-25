//! How each session's last run ended (`<local>/last_runs/<session_id>.json`).
//!
//! The task registry knows how a run ended only until the engine stops, and
//! a run the engine stopped in the middle of leaves nothing that says so.
//! One small file per session does: written when a run starts, and again
//! when it ends. What changed since root last looked
//! ([`crate::principal::activity`]) reads them.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// This engine process. A run still `running` under another one was cut
/// short when that engine stopped.
static BOOT: LazyLock<String> = LazyLock::new(|| uuid::Uuid::new_v4().simple().to_string());

/// How a run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Finished,
    Failed,
    /// Stopped before it was done: by a person, or with the engine.
    Stopped,
}

/// A session's last run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRun {
    pub run_id: String,
    pub state: RunState,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    /// The engine process it ran in.
    #[serde(default)]
    boot: String,
}

impl LastRun {
    /// Its state, a run whose engine is gone being stopped.
    #[must_use]
    pub fn state_now(&self) -> RunState {
        if self.state == RunState::Running && self.boot != *BOOT {
            RunState::Stopped
        } else {
            self.state
        }
    }
}

fn dir_for(sessions_dir: &Path) -> PathBuf {
    sessions_dir.parent().map_or_else(
        || sessions_dir.join("last_runs"),
        |local| local.join("last_runs"),
    )
}

fn path_for(sessions_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let valid = !session_id.is_empty()
        && session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    valid.then(|| dir_for(sessions_dir).join(format!("{session_id}.json")))
}

/// The last run of session `session_id`, when one was recorded.
#[must_use]
pub fn of_session(sessions_dir: &Path, session_id: &str) -> Option<LastRun> {
    serde_json::from_slice(&std::fs::read(path_for(sessions_dir, session_id)?).ok()?).ok()
}

/// Drop the records of sessions `keep` says are gone.
pub fn prune(sessions_dir: &Path, keep: impl Fn(&str) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir_for(sessions_dir)) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let gone = path.extension().is_some_and(|x| x == "json")
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|id| !keep(id));
        if gone {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Records one run from its start to its end. Dropped without
/// [`RunRecord::end`], the run was stopped.
pub struct RunRecord {
    path: Option<PathBuf>,
    run: LastRun,
}

impl RunRecord {
    /// Run `run_id` starts in session `session_id`.
    #[must_use]
    pub fn begin(sessions_dir: Option<&Path>, session_id: &str, run_id: &str) -> Self {
        let record = Self {
            path: sessions_dir.and_then(|dir| path_for(dir, session_id)),
            run: LastRun {
                run_id: run_id.to_string(),
                state: RunState::Running,
                started_at: Utc::now(),
                ended_at: None,
                boot: BOOT.clone(),
            },
        };
        record.save();
        record
    }

    /// The run ended as `state`.
    pub fn end(&mut self, state: RunState) {
        self.run.state = state;
        self.run.ended_at = Some(Utc::now());
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&self.run)?)?;
            std::fs::rename(tmp, path)
        };
        if let Err(e) = write() {
            tracing::warn!(path = %path.display(), "last run not saved: {e}");
        }
    }
}

impl Drop for RunRecord {
    fn drop(&mut self) {
        if self.run.state == RunState::Running {
            self.end(RunState::Stopped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_recorded_as_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        let state = |id: &str| of_session(&sessions, id).map(|run| run.state_now());

        let mut run = RunRecord::begin(Some(&sessions), "s1", "r1");
        assert_eq!(state("s1"), Some(RunState::Running));
        run.end(RunState::Failed);
        drop(run);
        assert_eq!(state("s1"), Some(RunState::Failed));

        // Dropped in the middle: stopped.
        drop(RunRecord::begin(Some(&sessions), "s2", "r2"));
        assert_eq!(state("s2"), Some(RunState::Stopped));

        // Its engine is gone: stopped too.
        let mut cut = of_session(&sessions, "s2").unwrap();
        cut.state = RunState::Running;
        cut.boot = "an earlier engine".into();
        let path = path_for(&sessions, "s3").unwrap();
        std::fs::write(path, serde_json::to_vec(&cut).unwrap()).unwrap();
        assert_eq!(state("s3"), Some(RunState::Stopped));

        prune(&sessions, |id| id == "s1");
        assert!(state("s1").is_some());
        assert_eq!(state("s2"), None);
        assert!(path_for(&sessions, "../x").is_none());
    }
}
