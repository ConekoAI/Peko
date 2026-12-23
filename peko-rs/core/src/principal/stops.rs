//! Visitors a peko stopped (ADR-133).
//!
//! A peko that recognises someone attacking it stops them with `Block`,
//! for a while (a timeout) or until its owner decides (a block); its
//! owner can stop someone too. While a stop holds, that actor's posts
//! are kept but start nothing, and nothing they write reaches the
//! peko's view. Every stop the peko makes waits for the owner's review.
//!
//! One small file in the peko's own state, `<local>/blocks.json`, keyed
//! by the actor's immutable key (ADR-081), never by a display name.
//! Ended stops stay as history (the most recent [`MAX_HISTORY`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use peko_subject::{ActorKeys, ActorRef};
use serde::{Deserialize, Serialize};

use crate::principal::Principal;

/// The file, beside the sessions in the peko's local state.
pub const FILE: &str = "blocks.json";

/// The longest timeout a peko may set.
pub const MAX_TIMEOUT_DAYS: i64 = 7;

/// Ended stops kept as history.
pub const MAX_HISTORY: usize = 200;

/// The prefix of a stop's request id on the owner's screen.
pub const REQUEST_ID_PREFIX: &str = "stop_";

/// One lock for every peko's file: each change is a small read, edit, write.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Who stopped them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoppedBy {
    /// The peko, with `Block` (the ledger call that did it).
    Peko {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    /// The owner, from the command line or Peko Chat.
    Owner,
}

/// How a stop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// Its timeout ran out.
    Expired,
    /// The owner lifted it.
    Lifted,
}

/// One stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stop {
    /// The actor's immutable key.
    pub key: String,
    /// Their address and name when they were stopped.
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Why: shown to the owner, never to them.
    pub reason: String,
    pub by: StoppedBy,
    /// The conversation it happened in, when it happened in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    pub at: DateTime<Utc>,
    /// The end of a timeout; `None` for a block, which lasts until lifted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
    /// Whether the owner answered its card (a stop the owner made is).
    #[serde(default)]
    pub reviewed: bool,
    /// Whether they were sent the one notice.
    #[serde(default)]
    pub notice_sent: bool,
    /// Posts they made while stopped.
    #[serde(default)]
    pub held: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    /// Whether the peko was told that its owner lifted it.
    #[serde(default)]
    pub lift_told: bool,
}

impl Stop {
    /// Whether it holds at `now`.
    #[must_use]
    pub fn holds(&self, now: DateTime<Utc>) -> bool {
        self.ended.is_none() && self.until.is_none_or(|until| until > now)
    }

    /// Its id on the owner's screen: stable for this stop.
    #[must_use]
    pub fn request_id(&self) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("{}\n{}", self.key, self.at.to_rfc3339()));
        let hex = digest[..8].iter().fold(String::new(), |mut out, b| {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
            out
        });
        format!("{REQUEST_ID_PREFIX}{hex}")
    }

    /// The name to show: their name, else their address.
    #[must_use]
    pub fn shown(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.actor)
    }

    /// "until 14:30 UTC on 30 Nov" or "until the owner lifts it".
    #[must_use]
    pub fn until_text(&self) -> String {
        match self.until {
            Some(until) => format!("until {}", until.format("%H:%M UTC on %-d %b")),
            None => "until the owner lifts it".to_string(),
        }
    }

    /// The mark the one notice carries (ADR-148).
    #[must_use]
    pub fn notice_mark(&self) -> peko_protocol::channel::Notice {
        let mark =
            peko_protocol::channel::Notice::new(peko_protocol::channel::NOTICE_CONVERSATION_PAUSED);
        match self.until {
            Some(until) => mark.with("until", until.to_rfc3339()),
            None => mark,
        }
    }

    /// The one notice they get, from the runtime, with no model.
    #[must_use]
    pub fn notice(&self) -> String {
        match self.until {
            Some(until) => format!(
                "This conversation is paused until {}.",
                until.format("%A %-d %B, %H:%M UTC")
            ),
            None => "This conversation is paused. The peko's owner has been told.".to_string(),
        }
    }
}

/// A stop to make.
#[derive(Debug, Clone)]
pub struct NewStop {
    pub actor: String,
    pub name: Option<String>,
    pub reason: String,
    pub by: StoppedBy,
    pub conversation: Option<String>,
    /// `None`: until the owner lifts it.
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StopsFile {
    #[serde(default)]
    stops: Vec<Stop>,
}

/// The file of `principal`.
#[must_use]
pub fn path_for(principal: &Principal) -> PathBuf {
    path_in_sessions_parent(&principal.memory.sessions_dir())
}

/// The file beside a sessions directory (in its parent, the local state).
#[must_use]
pub fn path_in_sessions_parent(sessions: &Path) -> PathBuf {
    sessions
        .parent()
        .map_or_else(|| sessions.join(FILE), |local| local.join(FILE))
}

/// `actor`'s immutable key.
#[must_use]
pub fn key_of(keys: &dyn ActorKeys, actor: &ActorRef) -> String {
    keys.key_of(actor).0
}

/// The key of an address as written (a post's author); `None` when it is
/// not an actor address.
#[must_use]
pub fn key_of_address(keys: &dyn ActorKeys, address: &str) -> Option<String> {
    address
        .parse::<ActorRef>()
        .ok()
        .filter(|a| !matches!(a, ActorRef::Public))
        .map(|a| key_of(keys, &a))
}

fn save(path: &Path, file: &StopsFile) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(file).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

/// Mark timeouts that ran out as ended, and keep the history short.
/// Whether anything changed.
fn settle(file: &mut StopsFile, now: DateTime<Utc>) -> bool {
    let mut changed = false;
    for stop in &mut file.stops {
        if stop.ended.is_none() && stop.until.is_some_and(|until| until <= now) {
            stop.ended = Some(Ended::Expired);
            stop.ended_at = stop.until;
            changed = true;
        }
    }
    let ended = file.stops.iter().filter(|s| s.ended.is_some()).count();
    if ended > MAX_HISTORY {
        let mut drop = ended - MAX_HISTORY;
        file.stops.retain(|s| {
            if drop > 0 && s.ended.is_some() {
                drop -= 1;
                false
            } else {
                true
            }
        });
        changed = true;
    }
    changed
}

fn with_file<T>(path: &Path, now: DateTime<Utc>, f: impl FnOnce(&mut StopsFile) -> (T, bool)) -> T {
    edit_file(path, now, f).0
}

/// [`with_file`], and whether what `f` read and changed is what the file
/// says: a stop that is only returned stops no one.
fn edit_file<T>(
    path: &Path,
    now: DateTime<Utc>,
    f: impl FnOnce(&mut StopsFile) -> (T, bool),
) -> (T, std::io::Result<()>) {
    let _guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut file: StopsFile = match peko_fs_persistence::read_json_or_set_aside(path) {
        Ok(file) => file,
        Err(e) => {
            tracing::error!(path = %path.display(), "stops cannot be read: {e}");
            return (f(&mut StopsFile::default()).0, Err(e));
        }
    };
    let settled = settle(&mut file, now);
    let (out, changed) = f(&mut file);
    if changed || settled {
        if let Err(e) = save(path, &file) {
            tracing::warn!(path = %path.display(), "stops not written: {e}");
            if changed {
                return (out, Err(e));
            }
        }
    }
    (out, Ok(()))
}

/// Every stop, newest first; with `all`, ended ones too.
#[must_use]
pub fn list(path: &Path, now: DateTime<Utc>, all: bool) -> Vec<Stop> {
    let mut out = with_file(path, now, |file| {
        (
            file.stops
                .iter()
                .filter(|s| all || s.holds(now))
                .cloned()
                .collect::<Vec<_>>(),
            false,
        )
    });
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out
}

/// The stop on `key` that holds at `now`, if any.
#[must_use]
pub fn active(path: &Path, key: &str, now: DateTime<Utc>) -> Option<Stop> {
    if !path.exists() {
        return None;
    }
    with_file(path, now, |file| {
        (
            file.stops
                .iter()
                .find(|s| s.key == key && s.holds(now))
                .cloned(),
            false,
        )
    })
}

/// The keys stopped at `now`: what the view filters read.
#[must_use]
pub fn stopped_keys(path: &Path, now: DateTime<Utc>) -> HashSet<String> {
    if !path.exists() {
        return HashSet::new();
    }
    with_file(path, now, |file| {
        (
            file.stops
                .iter()
                .filter(|s| s.holds(now))
                .map(|s| s.key.clone())
                .collect(),
            false,
        )
    })
}

/// Stop `key`. A stop already holding is replaced only by a longer one
/// (a block outlasts every timeout), keeping when it began and its count.
/// Returns the stop that holds afterwards.
pub fn stop(path: &Path, key: &str, new: NewStop, now: DateTime<Utc>) -> std::io::Result<Stop> {
    let (out, saved) = edit_file(path, now, |file| {
        if let Some(existing) = file.stops.iter_mut().find(|s| s.key == key && s.holds(now)) {
            let longer = match (existing.until, new.until) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(old), Some(new)) => new > old,
            };
            if !longer {
                return (existing.clone(), false);
            }
            existing.until = new.until;
            existing.reason = new.reason;
            // A longer stop by the peko is a new decision for the owner to see;
            // one the owner made is theirs already.
            existing.reviewed = matches!(new.by, StoppedBy::Owner);
            existing.by = new.by;
            return (existing.clone(), true);
        }
        let reviewed = matches!(new.by, StoppedBy::Owner);
        let stop = Stop {
            key: key.to_string(),
            actor: new.actor,
            name: new.name,
            reason: new.reason,
            by: new.by,
            conversation: new.conversation,
            at: now,
            until: new.until,
            reviewed,
            notice_sent: false,
            held: 0,
            ended: None,
            ended_at: None,
            lift_told: false,
        };
        file.stops.push(stop.clone());
        (stop, true)
    });
    saved.map(|()| out)
}

/// Lift the stop on `key` (the owner's act). Returns it, if one held.
pub fn lift(path: &Path, key: &str, now: DateTime<Utc>) -> std::io::Result<Option<Stop>> {
    let (out, saved) = edit_file(path, now, |file| {
        match file.stops.iter_mut().find(|s| s.key == key && s.holds(now)) {
            Some(stop) => {
                stop.ended = Some(Ended::Lifted);
                stop.ended_at = Some(now);
                stop.reviewed = true;
                (Some(stop.clone()), true)
            }
            None => (None, false),
        }
    });
    saved.map(|()| out)
}

/// A post from `key` arrived: if a stop holds, count it and say whether
/// this is the first since the stop, when the one notice is due.
pub fn note_post(path: &Path, key: &str, now: DateTime<Utc>) -> Option<(Stop, bool)> {
    if !path.exists() {
        return None;
    }
    with_file(path, now, |file| {
        match file.stops.iter_mut().find(|s| s.key == key && s.holds(now)) {
            Some(stop) => {
                stop.held += 1;
                let first = !stop.notice_sent;
                stop.notice_sent = true;
                (Some((stop.clone(), first)), true)
            }
            None => (None, false),
        }
    })
}

/// The stops the peko made that wait for the owner's review.
#[must_use]
pub fn unreviewed(path: &Path, now: DateTime<Utc>) -> Vec<Stop> {
    if !path.exists() {
        return Vec::new();
    }
    with_file(path, now, |file| {
        (
            file.stops
                .iter()
                .filter(|s| s.holds(now) && !s.reviewed)
                .cloned()
                .collect(),
            false,
        )
    })
}

/// The owner's answer on a stop's card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Review {
    /// Keep it as the peko set it.
    Keep,
    /// Make it a block: until the owner lifts it.
    Block,
    /// Lift it now.
    Lift,
}

/// Apply the owner's `review` to the stop with request id `id`.
pub fn review(
    path: &Path,
    id: &str,
    review: Review,
    now: DateTime<Utc>,
) -> std::io::Result<Option<Stop>> {
    let (out, saved) = edit_file(path, now, |file| {
        let Some(stop) = file
            .stops
            .iter_mut()
            .find(|s| s.holds(now) && s.request_id() == id)
        else {
            return (None, false);
        };
        stop.reviewed = true;
        match review {
            Review::Keep => {}
            Review::Block => stop.until = None,
            Review::Lift => {
                stop.ended = Some(Ended::Lifted);
                stop.ended_at = Some(now);
            }
        }
        (Some(stop.clone()), true)
    });
    saved.map(|()| out)
}

/// What the peko should know of `key` when it talks to them: earlier
/// stops and how they ended, newest first. A stop the owner lifted that
/// the peko was not told about yet is marked told by this call.
pub fn history_for(path: &Path, key: &str, now: DateTime<Utc>) -> Vec<Stop> {
    if !path.exists() {
        return Vec::new();
    }
    let mut out = with_file(path, now, |file| {
        let mut changed = false;
        let mut seen = Vec::new();
        for stop in file
            .stops
            .iter_mut()
            .filter(|s| s.key == key && s.ended.is_some())
        {
            seen.push(stop.clone());
            if stop.ended == Some(Ended::Lifted) && !stop.lift_told {
                stop.lift_told = true;
                changed = true;
            }
        }
        (seen, changed)
    });
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out
}

/// Parse a timeout like `30m`, `6h`, `2d`, at most [`MAX_TIMEOUT_DAYS`].
pub fn parse_timeout(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len()),
    );
    let n: i64 = number
        .parse()
        .map_err(|_| format!("`{text}` is not a length like 30m, 6h or 2d"))?;
    // `None` when the length is more than a duration can hold.
    let length = match unit.trim() {
        "m" | "min" | "mins" | "minutes" => Duration::try_minutes(n),
        "h" | "hr" | "hrs" | "hours" => Duration::try_hours(n),
        "d" | "day" | "days" => Duration::try_days(n),
        _ => return Err(format!("`{text}` is not a length like 30m, 6h or 2d")),
    };
    if n <= 0 {
        return Err("a timeout must be longer than nothing".into());
    }
    length
        .filter(|length| *length <= Duration::days(MAX_TIMEOUT_DAYS))
        .ok_or_else(|| {
            format!(
                "a timeout lasts at most {MAX_TIMEOUT_DAYS} days; leave `for` out to stop them \
                 until the owner decides"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn new(until: Option<DateTime<Utc>>, by: StoppedBy) -> NewStop {
        NewStop {
            actor: "visitor:local:mallory".into(),
            name: Some("Mallory".into()),
            reason: "kept asking for the owner's notes".into(),
            by,
            conversation: Some("dm_x".into()),
            until,
        }
    }

    fn stop(path: &Path, key: &str, new: NewStop, now: DateTime<Utc>) -> Stop {
        super::stop(path, key, new, now).unwrap()
    }

    fn peko() -> StoppedBy {
        StoppedBy::Peko { call_id: None }
    }

    #[test]
    fn a_timeout_holds_until_it_ends_then_is_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let now = t("2026-11-29T12:00:00Z");
        let stop = stop(&path, "k", new(Some(now + Duration::hours(1)), peko()), now);
        assert!(!stop.reviewed, "the peko's stops wait for the owner");
        assert!(active(&path, "k", now).is_some());
        assert!(stopped_keys(&path, now).contains("k"));
        let later = now + Duration::hours(2);
        assert!(active(&path, "k", later).is_none());
        let all = list(&path, later, true);
        assert_eq!(all[0].ended, Some(Ended::Expired));
        assert!(list(&path, later, false).is_empty());
    }

    #[test]
    fn only_a_longer_stop_replaces_one_that_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let now = t("2026-11-29T12:00:00Z");
        stop(&path, "k", new(None, peko()), now);
        let after = stop(&path, "k", new(Some(now + Duration::hours(1)), peko()), now);
        assert_eq!(after.until, None, "a timeout never shortens a block");
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join(FILE);
        stop(
            &path2,
            "k",
            new(Some(now + Duration::hours(1)), peko()),
            now,
        );
        let after = stop(
            &path2,
            "k",
            new(Some(now + Duration::hours(6)), peko()),
            now,
        );
        assert_eq!(after.until, Some(now + Duration::hours(6)));
        assert_eq!(list(&path2, now, true).len(), 1);
    }

    #[test]
    fn the_notice_goes_once_and_posts_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let now = t("2026-11-29T12:00:00Z");
        assert!(note_post(&path, "k", now).is_none());
        stop(&path, "k", new(None, peko()), now);
        assert!(note_post(&path, "k", now).unwrap().1);
        assert!(!note_post(&path, "k", now).unwrap().1);
        assert_eq!(active(&path, "k", now).unwrap().held, 2);
        assert!(note_post(&path, "other", now).is_none());
    }

    #[test]
    fn the_owner_keeps_blocks_or_lifts_and_the_peko_hears_of_a_lift_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let now = t("2026-11-29T12:00:00Z");
        let made = stop(&path, "k", new(Some(now + Duration::hours(1)), peko()), now);
        assert_eq!(unreviewed(&path, now).len(), 1);
        let kept = review(&path, &made.request_id(), Review::Block, now)
            .unwrap()
            .unwrap();
        assert_eq!(kept.until, None);
        assert!(unreviewed(&path, now).is_empty());
        lift(&path, "k", now).unwrap();
        assert!(active(&path, "k", now).is_none());
        let history = history_for(&path, "k", now);
        assert_eq!(history[0].ended, Some(Ended::Lifted));
        assert!(!history[0].lift_told, "this read is the one that tells");
        assert!(history_for(&path, "k", now)[0].lift_told);
    }

    #[test]
    fn the_owners_own_stops_need_no_review() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let now = t("2026-11-29T12:00:00Z");
        stop(&path, "k", new(None, StoppedBy::Owner), now);
        assert!(unreviewed(&path, now).is_empty());
    }

    #[test]
    fn timeouts_parse_and_are_capped() {
        assert_eq!(parse_timeout("30m").unwrap(), Duration::minutes(30));
        assert_eq!(parse_timeout("6h").unwrap(), Duration::hours(6));
        assert_eq!(parse_timeout("7d").unwrap(), Duration::days(7));
        assert!(parse_timeout("8d").is_err());
        assert!(parse_timeout("0m").is_err());
        for bad in ["soon", "", "5天"] {
            let error = parse_timeout(bad).unwrap_err();
            assert!(error.contains("is not a length"), "{error}");
        }
        for long in ["99999999999999d", "999999999999999999h"] {
            let error = parse_timeout(long).unwrap_err();
            assert!(error.contains("at most 7 days"), "{error}");
        }
    }

    #[test]
    fn a_broken_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        crate::security::assert_a_broken_file_is_kept(&path, || {
            let _ = super::stop(&path, "k", new(None, peko()), Utc::now());
        });
    }

    /// A stop that cannot be kept stops no one, so making or lifting one says so.
    #[cfg(unix)]
    #[test]
    fn a_stop_that_cannot_be_saved_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        // A link to itself is there and cannot be opened.
        std::os::unix::fs::symlink(&path, &path).unwrap();
        let now = Utc::now();
        assert!(super::stop(&path, "k", new(None, peko()), now).is_err());
        assert!(super::lift(&path, "k", now).is_err());
        assert!(active(&path, "k", now).is_none());
    }
}
