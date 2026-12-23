//! Durable cross-runtime channel delivery: an outbox of envelopes not yet
//! confirmed by their recipient runtime, and a record of envelopes this
//! runtime has already applied.
//!
//! Channel events and invites travel source runtime → hub → recipient
//! runtime with no response channel, and the hub drops anything addressed
//! to a runtime that is not connected. So the source keeps every envelope
//! here until the recipient confirms it with a receipt
//! (`ChannelEvent::Received`, carried by the same relay), resending on a
//! backoff and whenever the tunnel reconnects. A resend reuses the
//! envelope's `request_id` but is signed afresh (signatures expire after
//! five minutes), and the recipient applies each `request_id` once
//! ([`ReceivedLog`]). The hub stays a stateless relay.
//!
//! On disk (under the channel runtime dir):
//! - `channel_delivery/outbox/<seq>-<request_id>.json` — one file per
//!   pending entry; the zero-padded sequence keeps send order across
//!   restarts.
//! - `channel_delivery/received.jsonl` — `{request_id, at}` per applied
//!   envelope, pruned of entries older than [`KEEP_FOR_DAYS`] on load.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use peko_channel::ChannelId;
use peko_protocol::channel::ChannelEvent;
use peko_subject::PrincipalId;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};
use tracing::warn;

/// How long an undelivered envelope is kept, and how long an applied
/// `request_id` is remembered.
pub(crate) const KEEP_FOR_DAYS: i64 = 30;

/// Longest wait between resends of one entry.
const MAX_BACKOFF_SECS: i64 = 3600;
/// First resend delay; doubles per attempt up to [`MAX_BACKOFF_SECS`].
const BASE_BACKOFF_SECS: i64 = 30;

/// What to (re)build and sign on each attempt.
// Nearly every item is an event; see `StoreSignal`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum OutboxItem {
    /// A channel event; `source` is the authoring subject's wire string
    /// (`ActorRef` `Display` form), re-parsed to load the author key.
    Event {
        channel: ChannelId,
        event: ChannelEvent,
        source: String,
    },
    /// A DM invite (`TunnelChannelPort::fanout_dm_invite`). A group's
    /// entry an older runtime queued is dropped on load: groups reach
    /// other computers by their roster chain (ADR-150 §4.4).
    Invite {
        channel: ChannelId,
        inviter: PrincipalId,
        creator_did: String,
        invitee: PrincipalId,
    },
    /// The local user's DM invite to a remote principal (ADR-090 D3,
    /// `TunnelChannelPort::open_hub_dm`); `invitee` is its signing DID.
    UserInvite {
        channel: ChannelId,
        invitee: PrincipalId,
    },
    /// A group's roster chain for the computer of a peko on it (ADR-150
    /// §4.4): how that computer makes its copy of the group, or takes the
    /// chain of one it holds without one. Sent as a `tunnel_group_roster`
    /// under the entry's own `request_id`, built from the chain as it is
    /// when sent; confirmed once that computer took it.
    Roster { channel: ChannelId },
    /// A group's invitation to a person (ADR-092 D2); the entry's
    /// recipient is their account (`user:hub:<id>`), which PekoHub
    /// delivers to each of their runtimes. Confirmed by their answer.
    GroupInvitation { channel: ChannelId, account: String },
    /// The local user's answer to a group's invitation (ADR-092 D2),
    /// to the computer that invited them.
    GroupJoin { channel: ChannelId, accept: bool },
}

/// Item kinds older runtimes kept here that nothing sends any more. An
/// entry of one is dropped on load, not retried.
const RETIRED_KINDS: &[&str] = &["group_join_request", "person_roster"];

impl OutboxItem {
    /// The channel this item belongs to.
    pub(crate) fn channel(&self) -> &ChannelId {
        match self {
            Self::Event { channel, .. }
            | Self::Invite { channel, .. }
            | Self::UserInvite { channel, .. }
            | Self::Roster { channel }
            | Self::GroupInvitation { channel, .. }
            | Self::GroupJoin { channel, .. } => channel,
        }
    }
}

/// One envelope awaiting its recipient's receipt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct OutboxEntry {
    pub seq: u64,
    pub request_id: String,
    pub recipient_runtime_id: String,
    pub item: OutboxItem,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub last_attempt: Option<DateTime<Utc>>,
}

impl OutboxEntry {
    /// The stable id of the message this entry carries, if it is a post.
    pub(crate) fn msg_id(&self) -> Option<&str> {
        match &self.item {
            OutboxItem::Event {
                event: ChannelEvent::Posted { msg_id, .. },
                ..
            } => msg_id.as_deref(),
            _ => None,
        }
    }

    /// Whether this entry should be (re)sent now.
    fn due(&self, now: DateTime<Utc>) -> bool {
        match self.last_attempt {
            None => true,
            Some(last) => {
                let shift = self.attempts.saturating_sub(1).min(16);
                let backoff = (BASE_BACKOFF_SECS << shift).min(MAX_BACKOFF_SECS);
                now >= last + ChronoDuration::seconds(backoff)
            }
        }
    }
}

/// The pending envelopes of this runtime.
pub(crate) struct ChannelOutbox {
    dir: PathBuf,
    state: Mutex<Option<BTreeMap<u64, OutboxEntry>>>,
    /// Signalled whenever entries are confirmed.
    confirmed: Notify,
}

impl ChannelOutbox {
    /// Keep pending message identity while following a peer's new host.
    pub(crate) async fn retarget(
        &self,
        channel: &ChannelId,
        old: &str,
        new: &str,
    ) -> anyhow::Result<()> {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        for entry in entries
            .values_mut()
            .filter(|e| e.recipient_runtime_id == old)
        {
            if entry.item.channel() != channel {
                continue;
            }
            entry.recipient_runtime_id = new.into();
            // Bootstrap the new mirror first; pending posts become due next tick.
            entry.last_attempt = Some(Utc::now());
            self.write(entry).await?;
        }
        Ok(())
    }
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            state: Mutex::new(None),
            confirmed: Notify::new(),
        }
    }

    fn file_for(&self, entry: &OutboxEntry) -> PathBuf {
        self.dir
            .join(format!("{:020}-{}.json", entry.seq, entry.request_id))
    }

    /// The loaded entries (reading the directory on first use), with
    /// expired ones dropped.
    async fn loaded<'a>(
        &self,
        guard: &'a mut Option<BTreeMap<u64, OutboxEntry>>,
    ) -> &'a mut BTreeMap<u64, OutboxEntry> {
        if guard.is_none() {
            *guard = Some(load_entries(&self.dir).await);
        }
        let entries = guard.as_mut().expect("just loaded");
        let cutoff = Utc::now() - ChronoDuration::days(KEEP_FOR_DAYS);
        let expired: Vec<u64> = entries
            .iter()
            .filter(|(_, e)| e.created_at < cutoff)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in expired {
            if let Some(entry) = entries.remove(&seq) {
                warn!(
                    request_id = %entry.request_id,
                    recipient = %entry.recipient_runtime_id,
                    "channel outbox: giving up on an envelope undelivered for {KEEP_FOR_DAYS} days"
                );
                let _ = tokio::fs::remove_file(self.file_for(&entry)).await;
            }
        }
        entries
    }

    /// Persist a new entry for `recipient` and return it.
    pub(crate) async fn enqueue(
        &self,
        recipient_runtime_id: &str,
        item: OutboxItem,
    ) -> anyhow::Result<OutboxEntry> {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        let seq = entries.keys().next_back().map_or(0, |last| last + 1);
        let entry = OutboxEntry {
            seq,
            request_id: uuid::Uuid::new_v4().to_string(),
            recipient_runtime_id: recipient_runtime_id.to_string(),
            item,
            created_at: Utc::now(),
            attempts: 0,
            last_attempt: None,
        };
        self.write(&entry).await?;
        entries.insert(seq, entry.clone());
        Ok(entry)
    }

    async fn write(&self, entry: &OutboxEntry) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.dir).await?;
        let path = self.file_for(entry);
        let tmp = path.with_extension("json.tmp");
        tokio::fs::write(&tmp, serde_json::to_vec(entry)?).await?;
        tokio::fs::rename(&tmp, &path).await?;
        Ok(())
    }

    /// Entries due for a (re)send, oldest first. `force` ignores backoff
    /// (the tunnel just reconnected).
    pub(crate) async fn due(&self, force: bool) -> Vec<OutboxEntry> {
        let now = Utc::now();
        let mut guard = self.state.lock().await;
        self.loaded(&mut guard)
            .await
            .values()
            .filter(|e| force || e.due(now))
            .cloned()
            .collect()
    }

    /// Every entry waiting for `recipient_runtime_id`, oldest first,
    /// whatever its backoff.
    pub(crate) async fn pending_for(&self, recipient_runtime_id: &str) -> Vec<OutboxEntry> {
        let mut guard = self.state.lock().await;
        self.loaded(&mut guard)
            .await
            .values()
            .filter(|e| e.recipient_runtime_id == recipient_runtime_id)
            .cloned()
            .collect()
    }

    /// Record a send attempt of `sent`. Nothing happens when it is no longer
    /// here: a later entry can carry its `seq`, but never its `request_id`.
    pub(crate) async fn attempted(&self, sent: &OutboxEntry) {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        if let Some(entry) = entries
            .get_mut(&sent.seq)
            .filter(|e| e.request_id == sent.request_id)
        {
            entry.attempts = entry.attempts.saturating_add(1);
            entry.last_attempt = Some(Utc::now());
            // Still under the lock: a receipt must not remove the file
            // between here and the write, or the entry would be back after a
            // restart.
            if let Err(e) = self.write(entry).await {
                warn!("channel outbox: could not record a send attempt: {e}");
            }
        }
    }

    /// Drop an entry that can never be sent (its envelope cannot be built).
    /// Like [`Self::attempted`], it touches no other entry with its `seq`.
    pub(crate) async fn discard(&self, unsendable: &OutboxEntry) {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        if entries
            .get(&unsendable.seq)
            .is_some_and(|e| e.request_id == unsendable.request_id)
        {
            entries.remove(&unsendable.seq);
            let _ = tokio::fs::remove_file(self.file_for(unsendable)).await;
        }
    }

    /// Forget every entry for `recipient_runtime_id` in `channel` (ADR-092
    /// D2: a person answered the group's invitation).
    pub(crate) async fn forget_for(&self, recipient_runtime_id: &str, channel: &ChannelId) {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        let done: Vec<u64> = entries
            .iter()
            .filter(|(_, e)| {
                e.recipient_runtime_id == recipient_runtime_id && e.item.channel() == channel
            })
            .map(|(seq, _)| *seq)
            .collect();
        for seq in done {
            if let Some(entry) = entries.remove(&seq) {
                let _ = tokio::fs::remove_file(self.file_for(&entry)).await;
            }
        }
    }

    /// `recipient` confirmed `request_ids`: forget them. Returns the
    /// entries confirmed.
    pub(crate) async fn confirm(
        &self,
        recipient_runtime_id: &str,
        request_ids: &[String],
    ) -> Vec<OutboxEntry> {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        let done: Vec<u64> = entries
            .iter()
            .filter(|(_, e)| {
                e.recipient_runtime_id == recipient_runtime_id
                    && request_ids.contains(&e.request_id)
            })
            .map(|(seq, _)| *seq)
            .collect();
        let mut confirmed = Vec::new();
        for seq in &done {
            if let Some(entry) = entries.remove(seq) {
                let _ = tokio::fs::remove_file(self.file_for(&entry)).await;
                confirmed.push(entry);
            }
        }
        drop(guard);
        if !confirmed.is_empty() {
            self.confirmed.notify_waiters();
        }
        confirmed
    }

    /// The posts in `channel` some recipient has not confirmed yet, by
    /// `msg_id`, oldest first (a client marks them as waiting).
    pub(crate) async fn pending_msgs_in(&self, channel: &ChannelId) -> Vec<String> {
        let mut guard = self.state.lock().await;
        let entries = self.loaded(&mut guard).await;
        let mut pending: Vec<(u64, String)> = entries
            .values()
            .filter(|e| e.item.channel() == channel)
            .filter_map(|e| e.msg_id().map(|id| (e.seq, id.to_string())))
            .collect();
        pending.sort();
        let mut ids: Vec<String> = Vec::new();
        for (_, id) in pending {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    /// Whether any entry carrying message `msg_id` is still unconfirmed.
    pub(crate) async fn pending_msg(&self, msg_id: &str) -> bool {
        let mut guard = self.state.lock().await;
        self.loaded(&mut guard)
            .await
            .values()
            .any(|e| e.msg_id() == Some(msg_id))
    }

    /// Wait until every recipient confirmed message `msg_id`, or
    /// `timeout` passes. `true` when confirmed.
    pub(crate) async fn wait_confirmed(&self, msg_id: &str, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.confirmed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.pending_msg(msg_id).await {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return !self.pending_msg(msg_id).await;
            }
        }
    }
}

/// Unsent posts in `channels`, read from the outbox directory `dir` on
/// disk (ADR-091 D5: what unregistering would lose).
pub(crate) async fn unsent_posts_in(dir: &Path, channels: &[ChannelId]) -> usize {
    load_entries(dir)
        .await
        .values()
        .filter(|e| {
            matches!(&e.item, OutboxItem::Event { channel, event: ChannelEvent::Posted { .. }, .. }
                if channels.contains(channel))
        })
        .count()
}

/// Delete the outbox entries of `channels` from the outbox directory
/// `dir` on disk (ADR-091 D5: their conversations were deleted).
pub(crate) async fn forget_channels(dir: &Path, channels: &[ChannelId]) {
    for entry in load_entries(dir).await.values() {
        if channels.contains(entry.item.channel()) {
            let file = dir.join(format!("{:020}-{}.json", entry.seq, entry.request_id));
            let _ = tokio::fs::remove_file(file).await;
        }
    }
}

async fn load_entries(dir: &Path) -> BTreeMap<u64, OutboxEntry> {
    let mut out = BTreeMap::new();
    let Ok(mut read) = tokio::fs::read_dir(dir).await else {
        return out;
    };
    while let Ok(Some(item)) = read.next_entry().await {
        let path = item.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(e) => {
                warn!(file = %path.display(), "channel outbox: unreadable entry skipped: {e}");
                continue;
            }
        };
        match serde_json::from_slice::<OutboxEntry>(&bytes) {
            Ok(entry) if group_invite(&entry) => {
                warn!(file = %path.display(), "channel outbox: a group's invite is dropped");
                let _ = tokio::fs::remove_file(&path).await;
            }
            Ok(entry) => {
                out.insert(entry.seq, entry);
            }
            Err(_) if retired_kind(&bytes) => {
                warn!(file = %path.display(), "channel outbox: an entry of a retired kind is dropped");
                let _ = tokio::fs::remove_file(&path).await;
            }
            Err(e) => {
                warn!(file = %path.display(), "channel outbox: unreadable entry skipped: {e}")
            }
        }
    }
    out
}

/// Whether a stored entry carries an item of a kind nothing sends any
/// more ([`RETIRED_KINDS`]).
fn retired_kind(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|entry| {
            entry
                .pointer("/item/kind")
                .and_then(|kind| kind.as_str())
                .map(|kind| RETIRED_KINDS.contains(&kind))
        })
        .unwrap_or(false)
}

/// A group's invite an older runtime queued: a group's copy comes from
/// its roster chain now (ADR-150 §4.4), so it is not sent.
fn group_invite(entry: &OutboxEntry) -> bool {
    matches!(&entry.item, OutboxItem::Invite { channel, .. } if !channel.as_str().starts_with("dm_"))
}

/// The `request_id`s of inbound envelopes this runtime has applied, so a
/// resend is confirmed again but not applied twice.
pub(crate) struct ReceivedLog {
    path: PathBuf,
    seen: Mutex<Option<HashMap<String, DateTime<Utc>>>>,
}

#[derive(Serialize, Deserialize)]
struct ReceivedLine {
    request_id: String,
    at: DateTime<Utc>,
}

impl ReceivedLog {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            seen: Mutex::new(None),
        }
    }

    async fn loaded<'a>(
        &self,
        guard: &'a mut Option<HashMap<String, DateTime<Utc>>>,
    ) -> &'a mut HashMap<String, DateTime<Utc>> {
        if guard.is_none() {
            let cutoff = Utc::now() - ChronoDuration::days(KEEP_FOR_DAYS);
            let mut seen = HashMap::new();
            if let Ok(text) = tokio::fs::read_to_string(&self.path).await {
                for line in text.lines() {
                    if let Ok(row) = serde_json::from_str::<ReceivedLine>(line) {
                        if row.at >= cutoff {
                            seen.insert(row.request_id, row.at);
                        }
                    }
                }
                // Rewrite without the pruned rows.
                let kept: String = seen
                    .iter()
                    .filter_map(|(request_id, at)| {
                        serde_json::to_string(&ReceivedLine {
                            request_id: request_id.clone(),
                            at: *at,
                        })
                        .ok()
                    })
                    .map(|line| line + "\n")
                    .collect();
                let path = self.path.clone();
                let written = tokio::task::spawn_blocking(move || {
                    peko_fs_persistence::atomic_write(&path, kept.as_bytes())
                })
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e)));
                if let Err(e) = written {
                    warn!("channel delivery: could not prune the received log: {e}");
                }
            }
            *guard = Some(seen);
        }
        guard.as_mut().expect("just loaded")
    }

    /// Whether `request_id` was already applied.
    pub(crate) async fn contains(&self, request_id: &str) -> bool {
        let mut guard = self.seen.lock().await;
        self.loaded(&mut guard).await.contains_key(request_id)
    }

    /// Record `request_id` as applied. The line is written before the lock
    /// is given up, so that loading never rewrites the file under it.
    pub(crate) async fn record(&self, request_id: &str) {
        let mut guard = self.seen.lock().await;
        let at = Utc::now();
        let seen = self.loaded(&mut guard).await;
        seen.retain(|_, applied| *applied >= at - ChronoDuration::days(KEEP_FOR_DAYS));
        seen.insert(request_id.to_string(), at);
        let line = match serde_json::to_string(&ReceivedLine {
            request_id: request_id.to_string(),
            at,
        }) {
            Ok(line) => line + "\n",
            Err(_) => return,
        };
        if let Some(parent) = self.path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        use tokio::io::AsyncWriteExt;
        match tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .await
        {
            Ok(mut file) => {
                // tokio's `write_all` can return while the bytes are still
                // on their way to the file; flush so a reader that opens it
                // next (a restart) sees the line.
                let written = match file.write_all(line.as_bytes()).await {
                    Ok(()) => file.flush().await,
                    Err(e) => Err(e),
                };
                if let Err(e) = written {
                    warn!("channel delivery: could not record a received envelope: {e}");
                }
            }
            Err(e) => warn!("channel delivery: could not record a received envelope: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn retarget_preserves_pending_message_identity_across_restart() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let outbox = ChannelOutbox::new(dir.path().join("outbox"));
        let first = outbox.enqueue("old", posted("msg_stable")).await.unwrap();
        outbox
            .retarget(&ChannelId("chan_test0001".into()), "old", "new")
            .await
            .unwrap();
        let reloaded = ChannelOutbox::new(dir.path().join("outbox"));
        let entries = reloaded.due(true).await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].request_id, first.request_id);
        assert_eq!(entries[0].recipient_runtime_id, "new");
        assert_eq!(entries[0].msg_id(), Some("msg_stable"));
    }
    use super::*;

    fn posted(msg_id: &str) -> OutboxItem {
        OutboxItem::Event {
            channel: ChannelId("chan_test0001".into()),
            event: ChannelEvent::Posted {
                from: None,
                about: None,
                proof: None,
                acted_for: None,
                notice: None,
                channel: ChannelId("chan_test0001".into()),
                author: "prin_a".into(),
                parent: None,
                text: "hi".into(),
                at: "2026-10-12T00:00:00Z".into(),
                via: None,
                msg_id: Some(msg_id.into()),
                reply_to: None,
                attachments: Vec::new(),
                options: Vec::new(),
                model: None,
                board: None,
                ask: None,
                answers: None,
                react: None,
            },
            source: "prin_a".into(),
        }
    }

    /// A join request an older runtime queued for a group's home is
    /// dropped on load: nothing answers it any more.
    #[tokio::test]
    async fn an_entry_of_a_retired_kind_is_dropped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outbox");
        std::fs::create_dir_all(&path).unwrap();
        let old = path.join("7.json");
        std::fs::write(
            &old,
            serde_json::json!({
                "seq": 7,
                "request_id": "gjreq-1",
                "recipient_runtime_id": "did:key:home",
                "item": {"kind": "group_join_request", "channel": "chan_test0001", "invite": null},
                "created_at": "2026-12-01T00:00:00Z",
            })
            .to_string(),
        )
        .unwrap();
        // ADR-150 §4.4: and so are a person-owned group's roster and a
        // group's invite: a group's copy comes from its roster chain.
        let roster = path.join("8.json");
        std::fs::write(
            &roster,
            serde_json::json!({
                "seq": 8,
                "request_id": "proster-1",
                "recipient_runtime_id": "did:key:peer",
                "item": {"kind": "person_roster", "channel": "chan_test0001", "invitee": "did:key:zPeko"},
                "created_at": "2026-12-01T00:00:00Z",
            })
            .to_string(),
        )
        .unwrap();
        let invite = path.join("9.json");
        std::fs::write(
            &invite,
            serde_json::json!({
                "seq": 9,
                "request_id": "ginv-1",
                "recipient_runtime_id": "did:key:peer",
                "item": {
                    "kind": "invite",
                    "channel": "chan_test0001",
                    "inviter": "prin_a",
                    "creator_did": "did:key:zA",
                    "invitee": "did:key:zB",
                },
                "created_at": "2026-12-01T00:00:00Z",
            })
            .to_string(),
        )
        .unwrap();
        let outbox = ChannelOutbox::new(path);
        assert!(outbox.due(true).await.is_empty());
        assert!(!old.exists(), "the retired entry is removed from disk");
        assert!(!roster.exists() && !invite.exists());
    }

    /// Entries survive a restart in send order, are due once, back off
    /// after an attempt, and leave only when their recipient confirms.
    #[tokio::test]
    async fn entries_persist_back_off_and_leave_on_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = ChannelOutbox::new(dir.path().join("outbox"));
        let first = outbox.enqueue("did:key:r1", posted("msg_1")).await.unwrap();
        let second = outbox.enqueue("did:key:r1", posted("msg_2")).await.unwrap();
        assert!(first.seq < second.seq);

        let reloaded = ChannelOutbox::new(dir.path().join("outbox"));
        let due: Vec<String> = reloaded
            .due(false)
            .await
            .into_iter()
            .map(|e| e.request_id)
            .collect();
        assert_eq!(due, [first.request_id.clone(), second.request_id.clone()]);

        reloaded.attempted(&first).await;
        let due: Vec<u64> = reloaded
            .due(false)
            .await
            .into_iter()
            .map(|e| e.seq)
            .collect();
        assert_eq!(due, [second.seq], "an attempted entry backs off");
        assert_eq!(
            reloaded.due(true).await.len(),
            2,
            "a reconnect resends everything"
        );

        // Another runtime's receipt for the same id changes nothing.
        reloaded
            .confirm("did:key:other", std::slice::from_ref(&first.request_id))
            .await;
        assert!(reloaded.pending_msg("msg_1").await);
        reloaded
            .confirm("did:key:r1", std::slice::from_ref(&first.request_id))
            .await;
        assert!(!reloaded.pending_msg("msg_1").await);
        assert!(reloaded.pending_msg("msg_2").await);
        let again = ChannelOutbox::new(dir.path().join("outbox"));
        assert_eq!(
            again.due(true).await.len(),
            1,
            "confirmed entries are gone on disk"
        );
    }

    /// A receipt that arrives while the attempt is being recorded still
    /// removes the entry for good.
    #[tokio::test]
    async fn an_entry_confirmed_during_an_attempt_stays_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outbox");
        let outbox = ChannelOutbox::new(path.clone());
        for _ in 0..20 {
            let entry = outbox.enqueue("did:key:r1", posted("msg_1")).await.unwrap();
            // The attempt runs first and is still writing when the receipt
            // comes.
            tokio::join!(
                outbox.attempted(&entry),
                outbox.confirm("did:key:r1", std::slice::from_ref(&entry.request_id)),
            );
            assert!(ChannelOutbox::new(path.clone()).due(true).await.is_empty());
        }
    }

    /// Once the outbox is empty a new entry takes the first sequence
    /// number again. A send of the confirmed entry that finishes late must
    /// neither back off nor drop the new one.
    #[tokio::test]
    async fn a_late_attempt_or_discard_leaves_the_next_entry_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outbox");
        let outbox = ChannelOutbox::new(path.clone());
        let old = outbox.enqueue("did:key:r1", posted("msg_1")).await.unwrap();
        outbox
            .confirm("did:key:r1", std::slice::from_ref(&old.request_id))
            .await;
        let new = outbox.enqueue("did:key:r1", posted("msg_2")).await.unwrap();
        assert_eq!(old.seq, new.seq);

        outbox.attempted(&old).await;
        let due = outbox.due(false).await;
        assert_eq!(due.len(), 1, "the new entry is still due");
        assert_eq!(due[0].request_id, new.request_id);
        assert_eq!(due[0].attempts, 0);

        outbox.discard(&old).await;
        assert!(outbox.pending_msg("msg_2").await);
        assert_eq!(ChannelOutbox::new(path.clone()).due(true).await.len(), 1);

        outbox.discard(&new).await;
        assert!(ChannelOutbox::new(path).due(true).await.is_empty());
    }

    #[tokio::test]
    async fn waiting_for_confirmation_ends_on_receipt_or_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = std::sync::Arc::new(ChannelOutbox::new(dir.path().join("outbox")));
        let entry = outbox.enqueue("did:key:r1", posted("msg_1")).await.unwrap();
        assert!(
            !outbox
                .wait_confirmed("msg_1", std::time::Duration::from_millis(50))
                .await
        );
        let confirmer = std::sync::Arc::clone(&outbox);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            confirmer.confirm("did:key:r1", &[entry.request_id]).await;
        });
        assert!(
            outbox
                .wait_confirmed("msg_1", std::time::Duration::from_secs(5))
                .await
        );
    }

    /// What a client marks as waiting: each undelivered post of the
    /// channel once, oldest first, until its recipients confirm it.
    #[tokio::test]
    async fn undelivered_posts_are_listed_until_confirmed() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let outbox = ChannelOutbox::new(dir.path().join("outbox"));
        let channel = ChannelId("chan_test0001".into());
        let first = outbox.enqueue("pc1", posted("msg_1")).await.unwrap();
        outbox.enqueue("pc4", posted("msg_1")).await.unwrap();
        outbox.enqueue("pc1", posted("msg_2")).await.unwrap();
        assert_eq!(outbox.pending_msgs_in(&channel).await, ["msg_1", "msg_2"]);
        assert!(outbox
            .pending_msgs_in(&ChannelId("chan_other001".into()))
            .await
            .is_empty());
        outbox.confirm("pc1", &[first.request_id]).await;
        // msg_1 still waits for its other recipient.
        assert_eq!(outbox.pending_msgs_in(&channel).await, ["msg_1", "msg_2"]);
    }

    #[tokio::test]
    async fn the_received_log_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("received.jsonl");
        let log = ReceivedLog::new(path.clone());
        assert!(!log.contains("req-1").await);
        log.record("req-1").await;
        assert!(log.contains("req-1").await);
        assert!(ReceivedLog::new(path).contains("req-1").await);
    }

    /// Rows older than the outbox keeps an envelope are dropped: from the
    /// file on load, from memory as new ones are recorded.
    #[tokio::test]
    async fn the_received_log_forgets_what_can_no_longer_be_resent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("received.jsonl");
        let old = Utc::now() - ChronoDuration::days(KEEP_FOR_DAYS + 1);
        let row = |id: &str, at| {
            serde_json::to_string(&ReceivedLine {
                request_id: id.into(),
                at,
            })
            .unwrap()
        };
        let text = format!("{}\n{}\n", row("req-old", old), row("req-1", Utc::now()));
        std::fs::write(&path, text).unwrap();
        let log = ReceivedLog::new(path.clone());
        assert!(!log.contains("req-old").await);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("req-old"));

        log.seen
            .lock()
            .await
            .as_mut()
            .unwrap()
            .insert("req-aged".into(), old);
        log.record("req-2").await;
        assert!(!log.contains("req-aged").await);
        assert!(log.contains("req-1").await && log.contains("req-2").await);
    }
}
