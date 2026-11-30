//! Whom a board check-in acts for (ADR-134 D2 rule 4): the stamp of the
//! turn that claimed or last updated the item, kept in the peko's local
//! state. A check-in the keepalive brings back re-enters the conversation
//! with it (re-derived, only ever lowered), so the runtime never acts for
//! the owner on its own say, and work the owner asked for keeps the
//! owner's request.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use peko_tools_core::ActingFor;

/// The file beside the sessions.
pub const FILE: &str = "board_stamps.json";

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

fn load(path: &Path) -> BTreeMap<String, ActingFor> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Record that the turn `stamp` claimed or updated `item` in `channel`.
pub fn record(path: &Path, channel: &str, item: &str, stamp: &ActingFor) {
    let mut all = load(path);
    all.insert(key(channel, item), stamp.clone());
    // Keep the file small: the most recent 500 items.
    while all.len() > 500 {
        let Some(first) = all.keys().next().cloned() else {
            break;
        };
        all.remove(&first);
    }
    if let Ok(text) = serde_json::to_string(&all) {
        let _ = std::fs::write(path, text);
    }
}

/// The stamp that claimed the item a check-in key (`<item>@<time>`) names.
#[must_use]
pub fn for_check_in(path: &Path, channel: &str, check_in: &str) -> Option<ActingFor> {
    let item = check_in.split('@').next()?;
    load(path).remove(&key(channel, item))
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
}
