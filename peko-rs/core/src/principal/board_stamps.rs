//! Whom a board check-in acts for (ADR-134 D2 rule 4): the stamp of the
//! turn that claimed or last updated the item, kept in the peko's local
//! state. A check-in the keepalive brings back re-enters the conversation
//! with it (re-derived, only ever lowered), so the runtime never acts for
//! the owner on its own say, and work the owner asked for keeps the
//! owner's request.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use peko_tools_core::ActingFor;
use serde::{Deserialize, Serialize};

/// The file beside the sessions.
pub const FILE: &str = "board_stamps.json";

/// Items kept; the one recorded longest ago gives way.
const MAX_ITEMS: usize = 500;

/// One lock for every peko's file: each change is a small read, edit, write.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Serialize, Deserialize)]
struct Recorded {
    #[serde(flatten)]
    stamp: ActingFor,
    /// When; an entry without it counts as the oldest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<DateTime<Utc>>,
}

/// `<local>/board_stamps.json` for a peko whose sessions live in `sessions`.
#[must_use]
pub fn path_in_sessions_parent(sessions: &Path) -> PathBuf {
    sessions
        .parent()
        .map_or_else(|| sessions.join(FILE), |local| local.join(FILE))
}

fn key(channel: &str, item: &str) -> String {
    format!("{channel}|{item}")
}

/// Called under [`LOCK`].
fn load(path: &Path) -> std::io::Result<BTreeMap<String, Recorded>> {
    peko_fs_persistence::read_json_or_set_aside(path)
}

/// Record that the turn `stamp` claimed or updated `item` in `channel`.
pub fn record(path: &Path, channel: &str, item: &str, stamp: &ActingFor) {
    let _guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Err(e) = add(path, key(channel, item), stamp) {
        tracing::warn!(path = %path.display(), "a board item's stamp was not kept: {e}");
    }
}

fn add(path: &Path, key: String, stamp: &ActingFor) -> std::io::Result<()> {
    let mut all = load(path)?;
    all.insert(
        key,
        Recorded {
            stamp: stamp.clone(),
            at: Some(Utc::now()),
        },
    );
    while all.len() > MAX_ITEMS {
        let Some(oldest) = all
            .iter()
            .min_by_key(|(_, recorded)| recorded.at)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        all.remove(&oldest);
    }
    peko_fs_persistence::atomic_write(path, &serde_json::to_vec(&all)?)
}

/// The stamp that claimed the item a check-in key (`<item>@<time>`) names.
#[must_use]
pub fn for_check_in(path: &Path, channel: &str, check_in: &str) -> Option<ActingFor> {
    let item = check_in.split('@').next()?;
    let _guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    load(path)
        .inspect_err(|e| {
            tracing::warn!(path = %path.display(), "board stamps cannot be read: {e}");
        })
        .ok()?
        .remove(&key(channel, item))
        .map(|recorded| recorded.stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_in_finds_the_claiming_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let stamp = ActingFor::unattributed();
        record(&path, "chan_a", "msg_1", &stamp);
        assert_eq!(
            for_check_in(&path, "chan_a", "msg_1@2026-12-01T00:00:00+00:00"),
            Some(stamp)
        );
        assert_eq!(for_check_in(&path, "chan_b", "msg_1@x"), None);
    }

    /// A file written without times still loads, and its entries give way
    /// first; a new one stays wherever its key sorts.
    #[test]
    fn the_item_recorded_longest_ago_gives_way() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let stamp = ActingFor::unattributed();
        let old: BTreeMap<String, ActingFor> = (0..MAX_ITEMS)
            .map(|n| (key("chan_m", &format!("msg_{n:03}")), stamp.clone()))
            .collect();
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(
            for_check_in(&path, "chan_m", "msg_000@x"),
            Some(stamp.clone())
        );

        record(&path, "chan_a", "msg_new", &stamp);
        record(&path, "chan_a", "msg_a_newer", &stamp);
        assert!(for_check_in(&path, "chan_a", "msg_new@x").is_some());
        assert!(for_check_in(&path, "chan_a", "msg_a_newer@x").is_some());
        assert!(for_check_in(&path, "chan_m", "msg_000@x").is_none());
        assert!(for_check_in(&path, "chan_m", "msg_499@x").is_some());
        // An engine that knows no times reads it too.
        let read: BTreeMap<String, ActingFor> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(read.len(), MAX_ITEMS);
    }

    #[test]
    fn stamps_recorded_at_the_same_time_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::thread::scope(|s| {
            for n in 0..8 {
                let path = &path;
                s.spawn(move || {
                    record(path, "chan", &format!("m{n}"), &ActingFor::unattributed());
                });
            }
        });
        for n in 0..8 {
            assert!(for_check_in(&path, "chan", &format!("m{n}@x")).is_some());
        }
    }

    #[test]
    fn a_broken_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        crate::security::assert_a_broken_file_is_kept(&path, || {
            record(&path, "chan", "m", &ActingFor::unattributed());
        });
    }
}
