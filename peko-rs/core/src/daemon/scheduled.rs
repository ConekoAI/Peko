//! Scheduled messages: a message the local user wrote now, sent later.
//!
//! [`ScheduledStore`] keeps the waiting messages in
//! `{runtime}/scheduled/messages.json`, with its own copy of each attached
//! file under `{runtime}/scheduled/files/{id}/`. [`start`] sends each one
//! when its time comes, as the request the person would have sent then
//! (`principal_send_stream` to a peko, `channel_post` to a channel), so a
//! scheduled message reads exactly like one typed at that moment.
//!
//! This is not a cron job. A cron job is the peko's own: it runs a turn
//! for the peko, and the peko can list and change it. A scheduled message
//! is the person's words, and the peko first sees them when they arrive.
//!
//! A message is sent at most once: it leaves the file before the send
//! starts, and comes back, with the reason, only when the send was
//! refused before anything was posted. A message whose time passed while
//! the engine was off is sent when it starts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tracing::{info, warn};

use crate::daemon::state::AppState;
use crate::ipc::handlers::{RequestDispatcher, SEND_ACCEPTED};
use crate::ipc::packet::{RequestPacket, ResponsePacket, ScheduledMessage, ScheduledTarget};
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::server::PeerAddr;
use peko_auth::caller::CallerContext;

/// How many messages may wait at once.
pub(crate) const MAX_WAITING: usize = 100;

/// Look again at least this often.
const MAX_SLEEP: Duration = Duration::from_secs(30);
const MIN_SLEEP: Duration = Duration::from_secs(1);

/// A message to keep, as `scheduled_add` carries it.
#[derive(Debug, Clone)]
pub(crate) struct NewScheduled {
    pub target: ScheduledTarget,
    pub text: String,
    pub attachments: Vec<String>,
    pub model: Option<String>,
    pub reply_to: Option<String>,
    pub deliver_at: DateTime<Utc>,
}

/// The waiting messages, in memory and on disk.
pub(crate) struct ScheduledStore {
    dir: PathBuf,
    messages: Mutex<Vec<ScheduledMessage>>,
    /// Woken when the soonest message may have changed.
    changed: tokio::sync::Notify,
}

impl ScheduledStore {
    /// Open the store in `dir`. A file that cannot be read is set aside
    /// (`messages.json.unreadable`) and the store starts empty: the
    /// engine starts either way.
    pub(crate) fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let file = dir.join("messages.json");
        let messages = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice::<Vec<ScheduledMessage>>(&bytes) {
                Ok(messages) => messages,
                Err(e) => {
                    warn!(
                        "scheduled messages in {} cannot be read ({e}); set aside",
                        file.display()
                    );
                    let _ = std::fs::rename(&file, file.with_extension("json.unreadable"));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        Self {
            dir,
            messages: Mutex::new(messages),
            changed: tokio::sync::Notify::new(),
        }
    }

    /// Keep a message. Its files are copied here first, so they may
    /// change or go afterwards.
    ///
    /// # Errors
    ///
    /// A reason to show the person: nothing to send, a time that has
    /// passed, too many waiting, or a file that cannot be read.
    pub(crate) fn add(
        &self,
        new: NewScheduled,
        now: DateTime<Utc>,
    ) -> Result<ScheduledMessage, String> {
        if new.text.trim().is_empty() && new.attachments.is_empty() {
            return Err("[invalid] a scheduled message needs text or a file".into());
        }
        if new.deliver_at <= now {
            return Err("[invalid] that time has already passed".into());
        }
        if self.lock().len() >= MAX_WAITING {
            return Err(format!(
                "[invalid] {MAX_WAITING} messages are already waiting; send or remove some first"
            ));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let attachments = match self.copy_files(&id, &new.attachments) {
            Ok(copied) => copied,
            Err(reason) => {
                self.remove_files(&id);
                return Err(reason);
            }
        };
        let message = ScheduledMessage {
            id: id.clone(),
            target: new.target,
            text: new.text,
            attachments,
            model: new.model.filter(|m| !m.trim().is_empty()),
            reply_to: new.reply_to,
            deliver_at: new.deliver_at,
            created_at: now,
            error: None,
        };
        let mut messages = self.lock();
        messages.push(message.clone());
        if let Err(e) = self.write(&messages) {
            messages.pop();
            drop(messages);
            self.remove_files(&id);
            return Err(format!("the message could not be saved: {e}"));
        }
        drop(messages);
        self.changed.notify_one();
        Ok(message)
    }

    /// The waiting messages, soonest first.
    pub(crate) fn list(&self) -> Vec<ScheduledMessage> {
        let mut messages = self.lock().clone();
        messages.sort_by_key(|m| m.deliver_at);
        messages
    }

    /// Drop the message `id` and its files. `Ok(false)` when there is no
    /// such message (it was sent, or removed already).
    pub(crate) fn cancel(&self, id: &str) -> Result<bool, String> {
        let mut messages = self.lock();
        let Some(at) = messages.iter().position(|m| m.id == id) else {
            return Ok(false);
        };
        let removed = messages.remove(at);
        if let Err(e) = self.write(&messages) {
            messages.insert(at, removed);
            return Err(format!("the message could not be removed: {e}"));
        }
        drop(messages);
        self.remove_files(id);
        self.changed.notify_one();
        Ok(true)
    }

    /// Make the message `id` due now, clearing why it could not be sent
    /// before. `Ok(false)` when there is no such message.
    pub(crate) fn send_now(&self, id: &str, now: DateTime<Utc>) -> Result<bool, String> {
        let mut messages = self.lock();
        let Some(message) = messages.iter_mut().find(|m| m.id == id) else {
            return Ok(false);
        };
        let before = (message.deliver_at, message.error.take());
        message.deliver_at = now;
        if let Err(e) = self.write(&messages) {
            if let Some(message) = messages.iter_mut().find(|m| m.id == id) {
                (message.deliver_at, message.error) = before;
            }
            return Err(format!("the message could not be saved: {e}"));
        }
        drop(messages);
        self.changed.notify_one();
        Ok(true)
    }

    /// Change what the message `id` says, when it is sent, or both; what
    /// is `None` stays. A new time clears why the message could not be
    /// sent before: it is tried again then. `Ok(None)` when there is no
    /// such message.
    ///
    /// # Errors
    ///
    /// A reason to show the person: a time that has passed, or text
    /// emptied on a message with no file.
    pub(crate) fn update(
        &self,
        id: &str,
        text: Option<String>,
        deliver_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<Option<ScheduledMessage>, String> {
        let mut messages = self.lock();
        let Some(at) = messages.iter().position(|m| m.id == id) else {
            return Ok(None);
        };
        let before = messages[at].clone();
        let mut changed = before.clone();
        if let Some(text) = text {
            if text.trim().is_empty() && changed.attachments.is_empty() {
                return Err("[invalid] a scheduled message needs text or a file".into());
            }
            changed.text = text;
        }
        if let Some(deliver_at) = deliver_at {
            if deliver_at <= now {
                return Err("[invalid] that time has already passed".into());
            }
            changed.deliver_at = deliver_at;
            changed.error = None;
        }
        messages[at] = changed.clone();
        if let Err(e) = self.write(&messages) {
            messages[at] = before;
            return Err(format!("the message could not be saved: {e}"));
        }
        drop(messages);
        self.changed.notify_one();
        Ok(Some(changed))
    }

    /// Take the messages whose time has come out of the store, soonest
    /// first. A message that could not be sent before stays until
    /// [`Self::send_now`]. When the file cannot be written nothing is
    /// taken, so a message is never sent while the file still holds it.
    pub(crate) fn take_due(&self, now: DateTime<Utc>) -> Vec<ScheduledMessage> {
        let mut messages = self.lock();
        let is_due = |m: &ScheduledMessage| m.error.is_none() && m.deliver_at <= now;
        if !messages.iter().any(is_due) {
            return Vec::new();
        }
        let (mut due, rest): (Vec<_>, Vec<_>) = messages.iter().cloned().partition(is_due);
        if let Err(e) = self.write(&rest) {
            warn!("scheduled messages are due but the file cannot be written ({e}); waiting");
            return Vec::new();
        }
        *messages = rest;
        due.sort_by_key(|m| m.deliver_at);
        due
    }

    /// Put back a message that could not be sent, with the reason.
    pub(crate) fn put_back(&self, mut message: ScheduledMessage, error: String) {
        message.error = Some(error);
        let mut messages = self.lock();
        messages.push(message);
        if let Err(e) = self.write(&messages) {
            warn!("a scheduled message that could not be sent was not saved again: {e}");
        }
    }

    /// When the soonest message that can still be sent is due.
    pub(crate) fn next_due(&self) -> Option<DateTime<Utc>> {
        self.lock()
            .iter()
            .filter(|m| m.error.is_none())
            .map(|m| m.deliver_at)
            .min()
    }

    /// Remove the store's copies of the files of message `id`.
    pub(crate) fn remove_files(&self, id: &str) {
        let dir = self.files_dir(id);
        if dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                warn!("could not remove {}: {e}", dir.display());
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<ScheduledMessage>> {
        self.messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn files_dir(&self, id: &str) -> PathBuf {
        self.dir.join("files").join(id)
    }

    /// Copy each file to `files/{id}/{n}/{name}`: one folder a file, so
    /// two files of one name both keep it.
    fn copy_files(&self, id: &str, paths: &[String]) -> Result<Vec<String>, String> {
        let mut copied = Vec::with_capacity(paths.len());
        for (n, path) in paths.iter().enumerate() {
            let source = Path::new(path);
            let name = source
                .file_name()
                .filter(|_| source.is_absolute() && source.is_file())
                .ok_or_else(|| format!("[invalid] not a file: {path}"))?;
            let folder = self.files_dir(id).join(n.to_string());
            std::fs::create_dir_all(&folder)
                .map_err(|e| format!("the file {path} could not be kept: {e}"))?;
            let dest = folder.join(name);
            std::fs::copy(source, &dest)
                .map_err(|e| format!("the file {path} could not be kept: {e}"))?;
            copied.push(dest.to_string_lossy().into_owned());
        }
        Ok(copied)
    }

    /// Write the file whole: a temporary file, then a rename.
    fn write(&self, messages: &[ScheduledMessage]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let file = self.dir.join("messages.json");
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(messages)?)?;
        std::fs::rename(&tmp, &file)
    }
}

/// Start the task that sends each message when its time comes. Called
/// once from `Daemon::run`.
pub(crate) fn start(state: AppState) -> tokio::task::JoinHandle<()> {
    let store = state.scheduled_store();
    tokio::spawn(async move {
        loop {
            for message in store.take_due(Utc::now()) {
                tokio::spawn(deliver(state.clone(), Arc::clone(&store), message));
            }
            let wait = store
                .next_due()
                .map_or(MAX_SLEEP, |at| {
                    (at - Utc::now()).to_std().unwrap_or(Duration::ZERO)
                })
                .clamp(MIN_SLEEP, MAX_SLEEP);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = store.changed.notified() => {}
            }
        }
    })
}

/// Send one message that was taken out of the store, and put it back
/// with the reason if it was refused.
async fn deliver(state: AppState, store: Arc<ScheduledStore>, message: ScheduledMessage) {
    let sink = CaptureSink::default();
    let accepted = Arc::new(AtomicBool::new(false));
    let dispatched = SEND_ACCEPTED
        .scope(
            Arc::clone(&accepted),
            RequestDispatcher::dispatch(
                state,
                request_for(&message),
                &CallerContext::local(),
                &sink,
                &local_peer(),
            ),
        )
        .await;
    let seen = sink.seen();
    let sent = match &message.target {
        ScheduledTarget::Peko { .. } => accepted.load(Ordering::Relaxed),
        ScheduledTarget::Channel { .. } => seen.posted,
    };
    if sent {
        info!(id = %message.id, "scheduled message sent");
        store.remove_files(&message.id);
        return;
    }
    let reason = seen
        .error
        .or_else(|| dispatched.err().map(|e| e.to_string()))
        .unwrap_or_else(|| "the message was not sent".to_string());
    warn!(id = %message.id, "scheduled message not sent: {reason}");
    store.put_back(message, reason);
}

/// The request a scheduled message becomes when its time comes.
fn request_for(message: &ScheduledMessage) -> RequestPacket {
    match &message.target {
        ScheduledTarget::Peko { name } => RequestPacket::PrincipalSendStream {
            request_id: 0,
            name: name.clone(),
            message: message.text.clone(),
            override_model: message.model.clone(),
            attachments: message.attachments.clone(),
            send_as: None,
            answers: None,
            reply_to: message.reply_to.clone(),
            about: None,
        },
        ScheduledTarget::Channel { channel } => RequestPacket::ChannelPost {
            request_id: 0,
            channel: channel.clone(),
            sender_name: None,
            text: message.text.clone(),
            parent: None,
            attachments: message.attachments.clone(),
            model: message.model.clone(),
            answers: None,
            reply_to: message.reply_to.clone(),
            react: None,
        },
    }
}

/// The engine's own computer, as a request's peer.
fn local_peer() -> PeerAddr {
    #[cfg(windows)]
    {
        PeerAddr::Local
    }
    #[cfg(unix)]
    {
        PeerAddr::Unix(PathBuf::new())
    }
}

/// What the send answered, for a send nobody is listening to.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Seen {
    /// A `channel_posted` came back.
    posted: bool,
    /// The first reason the send gave for failing.
    error: Option<String>,
}

/// Takes every packet a send answers with and keeps only what tells
/// whether it went through. It never fails, so the run it starts goes on
/// as for a client that stays.
#[derive(Default)]
struct CaptureSink(Mutex<Seen>);

impl CaptureSink {
    fn seen(&self) -> Seen {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl ResponseSink for CaptureSink {
    async fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
        let Ok(packet) = ResponsePacket::from_bytes(bytes) else {
            return Ok(());
        };
        let mut seen = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match packet {
            ResponsePacket::ChannelPosted { .. } => seen.posted = true,
            ResponsePacket::Error { message, .. } => {
                seen.error.get_or_insert(message);
            }
            ResponsePacket::Done {
                success: false,
                error: Some(error),
                ..
            } => {
                seen.error.get_or_insert(error);
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as Span;

    fn to_peko(text: &str, deliver_at: DateTime<Utc>) -> NewScheduled {
        NewScheduled {
            target: ScheduledTarget::Peko {
                name: "mochi".into(),
            },
            text: text.into(),
            attachments: Vec::new(),
            model: None,
            reply_to: None,
            deliver_at,
        }
    }

    #[test]
    fn a_message_waits_until_its_time_and_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        let now = Utc::now();
        let later = store
            .add(to_peko("later", now + Span::hours(2)), now)
            .unwrap();
        let sooner = store
            .add(to_peko("sooner", now + Span::hours(1)), now)
            .unwrap();

        assert_eq!(
            store.list().iter().map(|m| &m.id).collect::<Vec<_>>(),
            [&sooner.id, &later.id],
            "soonest first"
        );
        assert_eq!(store.next_due(), Some(sooner.deliver_at));
        assert!(store.take_due(now + Span::minutes(59)).is_empty());

        let due = store.take_due(now + Span::minutes(61));
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].text, "sooner");
        assert!(
            store.take_due(now + Span::minutes(61)).is_empty(),
            "a taken message is not taken again"
        );
        assert_eq!(store.list().len(), 1);
    }

    /// The engine was off when the time came: the message is still in
    /// the file, and due, when the store opens again.
    #[test]
    fn a_message_survives_a_restart_and_is_due_late() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let kept = ScheduledStore::open(dir.path())
            .add(to_peko("hello", now + Span::minutes(5)), now)
            .unwrap();

        let reopened = ScheduledStore::open(dir.path());
        assert_eq!(reopened.list(), std::slice::from_ref(&kept));
        let due = reopened.take_due(now + Span::days(3));
        assert_eq!(due, [kept]);
        assert!(
            ScheduledStore::open(dir.path()).list().is_empty(),
            "a taken message has left the file, so it is not sent twice"
        );
    }

    #[test]
    fn a_refused_message_waits_with_its_reason_until_sent_now() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        let now = Utc::now();
        store
            .add(to_peko("hello", now + Span::minutes(1)), now)
            .unwrap();
        let message = store.take_due(now + Span::minutes(2)).remove(0);
        let id = message.id.clone();
        store.put_back(message, "Peko 'mochi' not found".into());

        assert_eq!(
            store.list()[0].error.as_deref(),
            Some("Peko 'mochi' not found")
        );
        assert_eq!(store.next_due(), None, "it does not retry on its own");
        assert!(store.take_due(now + Span::days(1)).is_empty());
        assert_eq!(
            ScheduledStore::open(dir.path()).list()[0].error.as_deref(),
            Some("Peko 'mochi' not found"),
            "the reason is saved"
        );

        assert!(store.send_now(&id, now + Span::minutes(3)).unwrap());
        let due = store.take_due(now + Span::minutes(3));
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].error, None);
        assert!(!store.send_now(&id, now).unwrap(), "gone once taken");
    }

    #[test]
    fn a_waiting_message_can_be_reworded_and_moved() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        let now = Utc::now();
        let kept = store
            .add(to_peko("helo", now + Span::hours(1)), now)
            .unwrap();

        let reworded = store
            .update(&kept.id, Some("hello".into()), None, now)
            .unwrap()
            .unwrap();
        assert_eq!(reworded.text, "hello");
        assert_eq!(reworded.deliver_at, kept.deliver_at, "the time stays");

        let later = now + Span::days(2);
        let moved = store
            .update(&kept.id, None, Some(later), now)
            .unwrap()
            .unwrap();
        assert_eq!(moved.text, "hello", "the words stay");
        assert_eq!(moved.deliver_at, later);
        assert!(store.take_due(now + Span::hours(2)).is_empty());
        assert_eq!(ScheduledStore::open(dir.path()).list(), [moved]);

        // Nothing that could not have been scheduled in the first place.
        let emptied = store.update(&kept.id, Some(" ".into()), None, now);
        assert!(emptied.unwrap_err().starts_with("[invalid]"));
        let past = store.update(&kept.id, None, Some(now - Span::minutes(1)), now);
        assert!(past.unwrap_err().contains("already passed"));
        assert_eq!(
            store.list()[0].text,
            "hello",
            "a refused change changes nothing"
        );
        assert_eq!(store.update("nope", None, Some(later), now), Ok(None));
    }

    /// A message that could not be sent is tried again at its new time.
    #[test]
    fn a_new_time_clears_why_a_message_was_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        let now = Utc::now();
        store
            .add(to_peko("hello", now + Span::minutes(1)), now)
            .unwrap();
        let message = store.take_due(now + Span::minutes(2)).remove(0);
        let id = message.id.clone();
        store.put_back(message, "Peko 'mochi' not found".into());

        let reworded = store.update(&id, Some("hi".into()), None, now).unwrap();
        assert!(reworded.unwrap().error.is_some(), "new words alone do not");
        let later = now + Span::hours(3);
        let moved = store.update(&id, None, Some(later), now).unwrap().unwrap();
        assert_eq!(moved.error, None);
        assert_eq!(store.next_due(), Some(later));
        assert_eq!(store.take_due(later).len(), 1);
    }

    #[test]
    fn files_are_copied_in_and_go_with_the_message() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("notes.txt");
        std::fs::write(&file, "v1").unwrap();
        let store = ScheduledStore::open(dir.path().join("scheduled"));
        let now = Utc::now();
        let mut new = to_peko("", now + Span::hours(1));
        // Two files of one name both keep it.
        new.attachments = vec![
            file.to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
        ];
        let kept = store.add(new, now).unwrap();

        // The original may change or go: the store sends its own copy.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(kept.attachments.len(), 2);
        assert_ne!(kept.attachments[0], kept.attachments[1]);
        for copy in &kept.attachments {
            let copy = Path::new(copy);
            assert_eq!(copy.file_name().unwrap(), "notes.txt");
            assert_eq!(std::fs::read_to_string(copy).unwrap(), "v1");
        }

        assert!(store.cancel(&kept.id).unwrap());
        assert!(!Path::new(&kept.attachments[0]).exists());
        assert!(!store.cancel(&kept.id).unwrap(), "already gone");
        assert!(store.list().is_empty());
    }

    #[test]
    fn what_cannot_be_sent_is_refused_when_scheduled() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScheduledStore::open(dir.path());
        let now = Utc::now();

        let empty = store.add(to_peko("  ", now + Span::hours(1)), now);
        assert!(empty.unwrap_err().starts_with("[invalid]"));

        let past = store.add(to_peko("hi", now - Span::seconds(1)), now);
        assert!(past.unwrap_err().contains("already passed"));

        let mut missing = to_peko("hi", now + Span::hours(1));
        missing.attachments = vec![dir.path().join("nope.png").to_string_lossy().into_owned()];
        assert!(store.add(missing, now).unwrap_err().contains("not a file"));
        let mut relative = to_peko("hi", now + Span::hours(1));
        relative.attachments = vec!["notes.txt".into()];
        assert!(store.add(relative, now).unwrap_err().contains("not a file"));
        assert!(store.list().is_empty());
        assert!(
            !dir.path().join("files").exists()
                || std::fs::read_dir(dir.path().join("files"))
                    .unwrap()
                    .next()
                    .is_none(),
            "a refused message leaves no files behind"
        );

        for n in 0..MAX_WAITING {
            store
                .add(to_peko(&format!("m{n}"), now + Span::hours(1)), now)
                .unwrap();
        }
        let full = store.add(to_peko("one more", now + Span::hours(1)), now);
        assert!(full.unwrap_err().contains("already waiting"));
    }

    #[test]
    fn an_unreadable_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("messages.json"), "{not json").unwrap();
        let store = ScheduledStore::open(dir.path());
        assert!(store.list().is_empty());
        assert!(dir.path().join("messages.json.unreadable").exists());
        let now = Utc::now();
        store
            .add(to_peko("hello", now + Span::hours(1)), now)
            .unwrap();
        assert_eq!(ScheduledStore::open(dir.path()).list().len(), 1);
    }

    #[test]
    fn a_message_becomes_the_send_it_stands_for() {
        let now = Utc::now();
        let mut message = ScheduledMessage {
            id: "a".into(),
            target: ScheduledTarget::Peko {
                name: "mochi".into(),
            },
            text: "good morning".into(),
            attachments: vec!["/tmp/a.png".into()],
            model: Some("fast".into()),
            reply_to: Some("m_1".into()),
            deliver_at: now,
            created_at: now,
            error: None,
        };
        match request_for(&message) {
            RequestPacket::PrincipalSendStream {
                name,
                message: text,
                override_model,
                attachments,
                send_as,
                answers,
                reply_to,
                about: None,
                ..
            } => {
                assert_eq!(name, "mochi");
                assert_eq!(text, "good morning");
                assert_eq!(override_model.as_deref(), Some("fast"));
                assert_eq!(attachments, ["/tmp/a.png"]);
                assert!(send_as.is_none() && answers.is_none());
                assert_eq!(reply_to.as_deref(), Some("m_1"));
            }
            other => panic!("expected a peko send, got {other:?}"),
        }

        message.target = ScheduledTarget::Channel {
            channel: "group:abc".into(),
        };
        match request_for(&message) {
            RequestPacket::ChannelPost {
                channel,
                sender_name,
                text,
                parent,
                attachments,
                model,
                reply_to,
                react,
                ..
            } => {
                assert_eq!(channel, "group:abc");
                assert_eq!(sender_name, None, "posted as the person themself");
                assert_eq!(text, "good morning");
                assert_eq!(parent, None);
                assert_eq!(attachments, ["/tmp/a.png"]);
                assert_eq!(model.as_deref(), Some("fast"));
                assert_eq!(reply_to.as_deref(), Some("m_1"));
                assert!(react.is_none());
            }
            other => panic!("expected a channel post, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_sink_keeps_what_tells_whether_the_send_went_through() {
        let sink = CaptureSink::default();
        let send = |packet: ResponsePacket| {
            let bytes = packet.to_bytes().unwrap();
            let sink = &sink;
            async move { sink.send_bytes(&bytes).await.unwrap() }
        };
        send(ResponsePacket::Heartbeat { request_id: 0 }).await;
        assert_eq!(sink.seen(), Seen::default());

        send(ResponsePacket::Error {
            request_id: 0,
            message: "Peko 'mochi' not found".into(),
        })
        .await;
        send(ResponsePacket::Done {
            request_id: 0,
            success: false,
            error: Some("later reason".into()),
        })
        .await;
        assert_eq!(
            sink.seen().error.as_deref(),
            Some("Peko 'mochi' not found"),
            "the first reason is the one kept"
        );
        assert!(!sink.seen().posted);

        sink.send_bytes(b"not a packet").await.unwrap();
        send(ResponsePacket::Done {
            request_id: 0,
            success: true,
            error: None,
        })
        .await;
        assert!(!sink.seen().posted, "only `channel_posted` says posted");
    }
}
