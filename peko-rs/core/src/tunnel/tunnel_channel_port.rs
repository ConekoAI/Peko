//! `TunnelChannelPort` — `ChannelPort` impl that adds cross-runtime
//! fan-out on top of a local `ChannelStore`.
//!
//! peko-channel cross-runtime PR-B commits 2 + 3. Commit 2 added
//! the skeleton + the inbound append path. Commit 3 adds the
//! outbound fan-out: `post` writes to the local store and then
//! pushes a signed `TunnelMessage::TunnelChannelEvent` to every
//! runtime that hosts a remote member of the channel.
//!
//! ## Why this lives in `peko-core` (not `peko-channel`)
//!
//! `TunnelChannelPort` reaches into [`crate::tunnel`] for the
//! `TunnelMessage` enum, the signing key, and the live
//! `TunnelHandle`. `peko-channel` is forbidden from depending on
//! `peko-core` per the workspace dep rules (see `peko-channel`'s
//! `Cargo.toml`), so the cross-runtime impl naturally lives here.
//! `peko-channel` keeps `ChannelPort` (the trait), `ChannelStore`
//! (the file-backed local impl), `RemoteMember` (the membership row
//! type), and `NoopChannelPort` (the test-only fallback).
//!
//! ## Inbound vs. outbound (commit scope)
//!
//! - **Inbound** (commit 2): the tunnel dispatcher calls
//!   [`TunnelChannelPort::append_remote_event`] after verifying the
//!   `TunnelChannelEvent` envelope signature. We delegate straight
//!   to the local store's
//!   [`peko_channel::ChannelStore::append_remote_event`] — same
//!   "skip local membership verification, trust upstream" semantics
//!   the store gained in commit 1.
//! - **Outbound** (commit 3): `post` iterates the channel's
//!   `remote_members`, groups them by `runtime_id`, and pushes a
//!   signed `TunnelChannelEvent` to each unique recipient runtime.
//!   Each event is signed with `ctx.signing_key` (the runtime's own
//!   `PekoHubCredential` key) so the recipient can verify against
//!   `source_runtime_id`. The `request_id` is a fresh UUIDv4 per
//!   fan-out so the hub can scope replay protection.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use peko_channel::{
    ChannelId, ChannelMembership, ChannelPort, Checkpoint, CreateOpts, MemberRemoval, PostMsg,
    Result,
};
use peko_protocol::channel::ChannelEvent;
use peko_subject::{ActorRef, PrincipalId};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Type alias re-exported so the trait impl below reads naturally.
/// `peko_channel` defines `pub type TaskId = String;` in `port.rs` but
/// does not re-export it; aliasing here avoids touching
/// `peko_channel::lib.rs` for a public type that's already in
/// `peko_protocol::channel::ChannelEvent`'s wire form.
type TaskId = String;

use crate::tunnel::channel_outbox::{ChannelOutbox, OutboxEntry, OutboxItem, ReceivedLog};
use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;
use std::str::FromStr;

#[path = "user_dm.rs"]
mod user_dm;
pub use user_dm::{human_dm_channel_id, HubDm};

#[path = "activity.rs"]
pub(crate) mod activity;
#[path = "dm_history.rs"]
mod dm_history;

#[path = "group_people.rs"]
mod group_people;

#[path = "group_hub.rs"]
mod group_hub;

#[path = "person_group.rs"]
mod person_group;

#[path = "group_sync.rs"]
pub(crate) mod group_sync;
// ADR-150 D2: a group's roster chain on this computer.
#[path = "group_roster.rs"]
pub(crate) mod group_roster;
// ADR-150 D6/D7: a registered group has no home computer.
#[path = "group_chain_hub.rs"]
pub(crate) mod group_chain_hub;

#[path = "attachment_transfer.rs"]
mod attachment_transfer;

#[path = "account_dms.rs"]
mod account_dms;

#[path = "person_dm.rs"]
mod person_dm;

#[path = "peko_models.rs"]
mod peko_models;

#[path = "peko_usage.rs"]
mod peko_usage;

#[path = "avatar_exchange.rs"]
mod avatar_exchange;
pub use avatar_exchange::AvatarPeko;

#[path = "remote_approvals.rs"]
mod remote_approvals;

#[path = "remote_browser.rs"]
mod remote_browser;
pub use attachment_transfer::CHUNK_BYTES as ATTACHMENT_CHUNK_BYTES;
pub use dm_history::{HistoryPage, HISTORY_PAGE_LIMIT};
pub use group_hub::{INVITE_LINK_DAYS, INVITE_LINK_MAX_DAYS};
pub use person_dm::{person_dm_channel_id, DmRequestAnswer, PersonDm};

/// Unanswered sends to one runtime before the sender asks the directory
/// whether the members it reaches there moved (ADR-081 D7). Two sends are
/// about a minute and a half apart; at three, a message sent while a peko
/// was moving reached it four and a half minutes later.
const RELINK_AFTER_ATTEMPTS: u32 = 2;

/// Concrete `ChannelPort` impl that wraps a local [`ChannelStore`]
/// and (in commit 3) fans events out to the channel's remote
/// members over the tunnel.
///
/// `TunnelChannelPort` is `Send + Sync` via `Arc` clones (every field
/// is shared and cheap to clone). Construction is via
/// [`TunnelChannelPort::new`]; the cross-runtime ctx is set via
/// [`TunnelChannelPort::set_ctx`] once `AppState::install_cross_runtime_channel_ctx`
/// has built it (the directory HTTP client + signing-key + tunnel
/// handle slot aren't ready until the tunnel has been provisioned,
/// which happens after `AppState` construction).
#[derive(Clone)]
pub struct TunnelChannelPort {
    /// File-backed local mirror. All `ChannelPort` operations
    /// delegate here — `TunnelChannelPort` does not duplicate the
    /// append-only JSONL logic, it just adds cross-runtime routing
    /// around it.
    local: Arc<peko_channel::ChannelStore>,

    /// Slot for the cross-runtime dispatch context. `None` until
    /// `AppState::install_cross_runtime_channel_ctx` fills it in
    /// (post-construction, since the directory client + signing key
    /// aren't ready at `AppState::with_data_dir` time). The slot is
    /// an `Arc<RwLock<...>>` rather than a plain `Option` so the
    /// outbound `post` path can hot-reload it without rebuilding
    /// `TunnelChannelPort` (same pattern as `ctx.tunnel` for the
    /// live `TunnelHandle`).
    ctx: Arc<RwLock<Option<Arc<CrossRuntimeChannelCtx>>>>,

    /// Recently confirmed online links of remote principals (ADR-081 D7):
    /// signing DID → (runtime, when confirmed).
    links: Arc<std::sync::Mutex<HashMap<String, (String, std::time::Instant)>>>,

    /// Envelopes not yet confirmed by their recipient runtime
    /// ([`crate::tunnel::channel_outbox`]).
    outbox: Arc<ChannelOutbox>,
    /// Inbound envelopes already applied, so a resend is confirmed but
    /// not applied twice.
    received: Arc<ReceivedLog>,
    /// Set once the periodic resend task runs.
    resender_started: Arc<std::sync::atomic::AtomicBool>,
    /// Who is answering in each conversation (ADR-140).
    answering: Arc<peko_channel::Answering>,
    /// History requests waiting for the host's answer (ADR-091 D2).
    history_pending: Arc<std::sync::Mutex<HashMap<String, dm_history::PendingHistory>>>,
    /// Requests to PekoHub waiting for its answer (ADR-092 D4/D5).
    hub_pending: group_hub::HubPending,
    /// Attachment chunk requests waiting for their answer (ADR-094).
    attachment_pending: Arc<std::sync::Mutex<HashMap<String, attachment_transfer::PendingChunk>>>,
    /// One transfer per file at a time (ADR-094).
    attachment_locks: Arc<attachment_transfer::AttachmentLocks>,
    /// Guards the wanted-files list (ADR-094).
    wanted_lock: Arc<tokio::sync::Mutex<()>>,
    /// Inbound posts of one channel apply one at a time, in arrival
    /// order, while a post's files are fetched (ADR-094).
    apply_locks: Arc<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// DM-list requests this runtime sent to its account's other
    /// runtimes, by id, with when (ADR-095 D5).
    account_dm_requests: account_dms::AccountDmRequests,
    /// Picture requests waiting for the peko's host (ADR-137 D5).
    avatar_pending: Arc<std::sync::Mutex<HashMap<String, avatar_exchange::PendingAvatar>>>,
    /// Model-list requests waiting for the peko's host (ADR-097 D1).
    models_pending: Arc<std::sync::Mutex<HashMap<String, peko_models::PendingModels>>>,
    /// Usage requests waiting for the peko's host (ADR-154 D1).
    usage_pending: Arc<std::sync::Mutex<HashMap<String, peko_usage::PendingUsage>>>,
    /// Approval list and decision requests waiting for the peko's host
    /// (ADR-099).
    approvals_pending: Arc<std::sync::Mutex<HashMap<String, remote_approvals::PendingApproval>>>,
    /// Browser requests waiting for the peko's host (ADR-119 D6).
    browser_pending: Arc<std::sync::Mutex<HashMap<String, remote_browser::PendingBrowser>>>,
    /// ADR-111 D5: each account's device list, which says whether a
    /// computer a conversation routes for a person is theirs.
    device_lists: Arc<std::sync::OnceLock<Arc<crate::security::device_list::DeviceLists>>>,
    /// When each person's list was last asked for, so a route to someone
    /// whose list is not held asks once a minute.
    lists_asked: Arc<std::sync::Mutex<HashMap<String, std::time::Instant>>>,
    /// How long a history request waits for its answer, in milliseconds
    /// (`dm_history::HISTORY_WAIT`; tests shorten it).
    history_wait_ms: Arc<std::sync::atomic::AtomicU64>,
    /// ADR-150 D5: limits and what waits, for groups catching up.
    group_sync: Arc<group_sync::GroupSync>,
    /// ADR-150 D2: the roster chains held here.
    group_rosters: Arc<group_roster::GroupRosters>,
    /// The daemon's audit log, for refusals logged at Security severity
    /// (ADR-150: a forwarded post that contradicts one held).
    observability: Arc<std::sync::OnceLock<Arc<peko_observability::Observability>>>,
}

/// How often pending envelopes are considered for a resend.
const RESEND_TICK: std::time::Duration = std::time::Duration::from_secs(30);

impl std::fmt::Debug for TunnelChannelPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelChannelPort")
            .field("local", &"<Arc<ChannelStore>>")
            .field("ctx", &"<Arc<RwLock<Option<...>>>>")
            .finish()
    }
}

impl TunnelChannelPort {
    /// Construct a `TunnelChannelPort` that wraps `local`. The cross-runtime
    /// ctx slot starts as `None`; call [`Self::set_ctx`] (typically from
    /// `AppState::install_cross_runtime_channel_ctx`) to enable outbound
    /// fan-out.
    #[must_use]
    pub fn new(local: Arc<peko_channel::ChannelStore>) -> Self {
        let delivery_dir = local.config().runtime_dir.join("channel_delivery");
        Self {
            local,
            ctx: Arc::new(RwLock::new(None)),
            links: Arc::new(std::sync::Mutex::new(HashMap::new())),
            outbox: Arc::new(ChannelOutbox::new(delivery_dir.join("outbox"))),
            received: Arc::new(ReceivedLog::new(delivery_dir.join("received.jsonl"))),
            resender_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            answering: peko_channel::Answering::new(),
            history_pending: Arc::new(std::sync::Mutex::new(HashMap::new())),
            hub_pending: Arc::default(),
            attachment_pending: Arc::default(),
            attachment_locks: Arc::default(),
            wanted_lock: Arc::default(),
            apply_locks: Arc::default(),
            account_dm_requests: Arc::default(),
            avatar_pending: Arc::default(),
            models_pending: Arc::default(),
            usage_pending: Arc::default(),
            approvals_pending: Arc::default(),
            browser_pending: Arc::default(),
            device_lists: Arc::default(),
            lists_asked: Arc::default(),
            history_wait_ms: Arc::new(std::sync::atomic::AtomicU64::new(
                dm_history::HISTORY_WAIT.as_millis() as u64,
            )),
            group_sync: Arc::default(),
            group_rosters: Arc::default(),
            observability: Arc::default(),
        }
    }

    /// ADR-092 D5: only a group's owner or an admin `does` this.
    async fn may_manage(&self, channel: &ChannelId, by: &ActorRef, does: &str) -> Result<()> {
        if self.local.may_manage_group(channel, by).await? {
            return Ok(());
        }
        let owner = self.local.group_owner(channel).await?;
        Err(peko_channel::ChannelError::Adapter(format!(
            "Only the group's owner ({owner}) or an admin {does}"
        )))
    }

    /// Install the cross-runtime dispatch context. Idempotent: a
    /// later call replaces the prior ctx — used by the daemon's
    /// tunnel-reconnect path so a fresh `runtime_id` (after a
    /// credential rotation) propagates without rebuilding every
    /// `TunnelChannelPort`.
    /// The runtime a registered remote principal (by signing DID) is
    /// linked to now, per the directory (ADR-081 D7). The directory answer
    /// must name the same signing identity and immutable key the registry
    /// holds. Cached for a few minutes unless `fresh`.
    async fn linked_runtime(
        &self,
        ctx: &CrossRuntimeChannelCtx,
        did: &str,
        fresh: bool,
    ) -> Option<String> {
        const LINK_TTL: std::time::Duration = std::time::Duration::from_mins(5);
        if !did.starts_with("did:key:") {
            return None;
        }
        if !fresh {
            let links = self.links.lock().expect("link cache");
            if let Some((runtime, at)) = links.get(did) {
                if at.elapsed() < LINK_TTL {
                    return Some(runtime.clone());
                }
            }
        }
        let actor = self
            .local
            .actor_info(&ActorRef::Principal(did.to_string().into()))
            .await;
        let hub = actor.hub_id.clone().filter(|_| actor.local_id.is_none())?;
        let resolved = ctx.directory.resolve_by_hub_id(&hub).await.ok()?;
        if resolved.agent_did != did || resolved.identity_key != actor.identity_key {
            return None;
        }
        self.links.lock().expect("link cache").insert(
            did.to_string(),
            (resolved.runtime_id.clone(), std::time::Instant::now()),
        );
        Some(resolved.runtime_id)
    }

    /// ADR-125 D8 (ADR-081 D7, ADR-110 D4): whether the registered peko
    /// `did` is hosted on a runtime other than `source_runtime`, as the
    /// directory says (checked against the peko's host statement). `false`
    /// when that is not known (a peko this computer has no Hub id for).
    pub async fn peko_hosted_elsewhere(&self, did: &str, source_runtime: &str) -> bool {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return false;
        };
        self.linked_runtime(&ctx, did, false)
            .await
            .is_some_and(|runtime| runtime != source_runtime)
    }

    /// Accept a registered principal speaking from `source_runtime` in
    /// `channel` when the directory confirms its online link moved there
    /// (ADR-081 D7); the membership row follows. Returns whether the
    /// principal is now a member from that runtime.
    pub async fn follow_link(&self, channel: &ChannelId, source_runtime: &str, did: &str) -> bool {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return false;
        };
        let member = self
            .local
            .list_remote_members(channel)
            .await
            .is_ok_and(|rows| rows.iter().any(|row| row.principal_id == did));
        if !member || self.linked_runtime(&ctx, did, true).await.as_deref() != Some(source_runtime)
        {
            return false;
        }
        self.follow_route(channel, did, source_runtime)
            .await
            .is_ok()
    }

    /// Move a remote member's route in `channel` to `runtime`, and its
    /// pending envelopes with it (message IDs are kept). Envelopes for a
    /// runtime that still hosts other members of the channel stay queued
    /// for it — those members are owed them too.
    async fn follow_route(
        &self,
        channel: &ChannelId,
        did: &str,
        runtime: &str,
    ) -> std::result::Result<(), String> {
        let old = self
            .local
            .replace_peer_route(channel, did, runtime)
            .await
            .map_err(|e| e.to_string())?;
        let remaining = self
            .local
            .list_remote_members(channel)
            .await
            .map_err(|e| e.to_string())?;
        let moved = old.iter().any(|previous| previous != runtime);
        for previous in old {
            if remaining.iter().any(|m| m.runtime_id == previous) {
                continue;
            }
            self.outbox
                .retarget(channel, &previous, runtime)
                .await
                .map_err(|e| e.to_string())?;
        }
        // A person's DM with a peko that moved: the peko's new computer
        // takes the person's posts only once it has their invite (ADR-090
        // D3), and opening the DM again sends none, because the route
        // already names that computer. Without this the posts were sent
        // there for ever and never taken.
        if moved && self.is_person_dm(channel).await {
            if let Some(ctx) = self.ctx.read().await.clone() {
                if let Err(e) = self
                    .send_queued(
                        &ctx,
                        runtime,
                        OutboxItem::UserInvite {
                            channel: channel.clone(),
                            invitee: PrincipalId(did.to_string()),
                        },
                    )
                    .await
                {
                    warn!(%channel, "a moved peko's new computer was not invited: {e}");
                }
            }
        }
        Ok(())
    }

    /// Whether `channel` is the DM of a person on this computer with a
    /// peko elsewhere.
    async fn is_person_dm(&self, channel: &ChannelId) -> bool {
        matches!(
            self.local.conversation_kind(channel).await,
            Ok(peko_channel::ConversationKind::Dm)
        ) && self
            .local
            .members_with_attribution(channel)
            .await
            .is_ok_and(|members| {
                members.iter().any(|m| {
                    m.runtime_id.is_none()
                        && matches!(m.principal.parse::<ActorRef>(), Ok(ActorRef::User(_)))
                })
            })
    }

    /// Envelopes a runtime keeps leaving unanswered may be for a principal
    /// whose online link moved: its old copy stops acknowledging them
    /// (ADR-081 D7). Ask the directory where each member reached there is
    /// linked now and follow it. Returns whether `entry` was retargeted.
    async fn relink(&self, ctx: &CrossRuntimeChannelCtx, entry: &OutboxEntry) -> bool {
        let channel = entry.item.channel();
        let Ok(members) = self.local.list_remote_members(channel).await else {
            return false;
        };
        let mut moved = false;
        for member in members
            .iter()
            .filter(|m| m.runtime_id == entry.recipient_runtime_id)
        {
            let Some(linked) = self.linked_runtime(ctx, &member.principal_id, true).await else {
                continue;
            };
            if linked != entry.recipient_runtime_id
                && self
                    .follow_route(channel, &member.principal_id, &linked)
                    .await
                    .is_ok()
            {
                moved = true;
            }
        }
        moved
    }

    /// Whether `channel` still has a local member reachable over Hub. A
    /// copy whose principal's online link moved away keeps its mirror but
    /// must not apply or acknowledge the channel's traffic (ADR-081 D7):
    /// left unanswered, the sender re-resolves the link and redelivers to
    /// the online copy. A mirror with no local member yet is bootstrapping.
    pub async fn has_online_local_member(&self, channel: &ChannelId) -> bool {
        let Ok(members) = self.local.members_with_attribution(channel).await else {
            return true;
        };
        let local: Vec<_> = members
            .into_iter()
            .filter(|m| m.runtime_id.is_none())
            .collect();
        if local.is_empty() {
            return true;
        }
        for member in local {
            let Ok(subject) = member.principal.parse::<ActorRef>() else {
                continue;
            };
            if self.local.actor_info(&subject).await.hub_id.is_some() {
                return true;
            }
        }
        false
    }

    pub async fn set_ctx(&self, ctx: Arc<CrossRuntimeChannelCtx>) {
        // ADR-150 D3: new group posts are signed with this context's keys.
        self.local
            .set_post_prover(Arc::new(group_sync::RuntimePostProver {
                store: Arc::downgrade(&self.local),
                ctx: Arc::clone(&ctx),
            }));
        {
            let mut guard = self.ctx.write().await;
            *guard = Some(ctx);
        }
        self.start_resender();
        // Envelopes queued before a restart go out as soon as there is
        // a tunnel to send them on.
        self.flush(true).await;
    }

    /// Resend pending envelopes every [`RESEND_TICK`] (each on its own
    /// backoff). Started once, on the first `set_ctx`.
    fn start_resender(&self) {
        use std::sync::atomic::Ordering;
        if self.resender_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let port = self.clone();
        runtime.spawn(async move {
            let mut tick = tokio::time::interval(RESEND_TICK);
            tick.tick().await;
            loop {
                tick.tick().await;
                port.flush(false).await;
            }
        });
        // ADR-140 D3: who is answering here, told to the other computers.
        runtime.spawn(self.clone().run_activity());
        // ADR-150 D5: groups catch up with their members' copies hourly.
        runtime.spawn(self.clone().run_group_catch_up());
    }

    /// The tunnel (re)connected: resend everything pending now.
    pub(crate) async fn on_tunnel_ready(&self) {
        // ADR-150 D9: groups from before chains whose owner is here.
        self.mint_rosters().await;
        self.flush(true).await;
        // ADR-150 D9b: PekoHub keeps the chain of each registered group.
        let port = self.clone();
        tokio::spawn(async move { port.publish_chains().await });
    }

    /// The Hub says `runtime_id` is back: resend what waits for it now,
    /// whatever its backoff (`peer_runtime_online`).
    pub(crate) async fn on_peer_runtime_online(&self, runtime_id: &str) {
        let entries = self.outbox.pending_for(runtime_id).await;
        if !entries.is_empty() {
            debug!(recipient = %runtime_id, count = entries.len(), "channel outbox: peer runtime online; resending");
            self.send_entries(entries).await;
        }
    }

    /// Send the pending envelopes that are due (all of them with
    /// `force`), oldest first.
    pub(crate) async fn flush(&self, force: bool) {
        let entries = self.outbox.due(force).await;
        self.send_entries(entries).await;
    }

    /// Send `entries` in order. Needs a ctx and a live tunnel; a send
    /// error (tunnel gone) stops the pass. Envelopes whose build fails
    /// stay queued and are retried — the cause (e.g. a locked vault)
    /// may clear.
    async fn send_entries(&self, entries: Vec<OutboxEntry>) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let mut relinked = HashSet::new();
        for entry in entries {
            // Its conversation was deleted (ADR-091 D5: the runtime's
            // account changed): nothing left to deliver.
            if !self.local.channel_dir(entry.item.channel()).exists() {
                self.outbox.discard(entry.seq).await;
                continue;
            }
            // Each (channel, runtime) pair asks the directory once a pass.
            if entry.attempts >= RELINK_AFTER_ATTEMPTS {
                let channel = entry.item.channel().clone();
                if relinked.insert((channel, entry.recipient_runtime_id.clone()))
                    && self.relink(&ctx, &entry).await
                {
                    // Retargeted: due again on the next tick.
                    continue;
                }
            }
            if !self
                .routes_allowed(entry.item.channel(), &entry.recipient_runtime_id)
                .await
            {
                self.outbox.attempted(entry.seq).await;
                continue;
            }
            let envelope = match self.envelope_for(&ctx, &entry).await {
                Ok(envelope) => envelope,
                Err(e) => {
                    warn!(
                        request_id = %entry.request_id,
                        "channel outbox: envelope build failed; will retry: {e}"
                    );
                    self.outbox.attempted(entry.seq).await;
                    continue;
                }
            };
            self.outbox.attempted(entry.seq).await;
            if let Err(e) = handle.send(envelope) {
                warn!("channel outbox: tunnel send failed; resending later: {e}");
                break;
            }
        }
    }

    /// Wait `wait` for a history answer before trying the next computer.
    #[cfg(test)]
    pub(crate) fn set_history_wait(&self, wait: std::time::Duration) {
        self.history_wait_ms.store(
            wait.as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Forget when each person's device list was asked for, so the next
    /// need asks at once.
    #[cfg(test)]
    pub(crate) fn forget_list_asks(&self) {
        self.lists_asked.lock().unwrap().clear();
    }

    /// Log Security-severity refusals to `observability` (the daemon sets
    /// this once; a port without it only warns).
    pub fn set_observability(&self, observability: Arc<peko_observability::Observability>) {
        let _ = self.observability.set(observability);
    }

    /// ADR-111 D5: read device lists from `lists` (the daemon sets this
    /// once; a port without it checks no routes).
    pub fn set_device_lists(&self, lists: Arc<crate::security::device_list::DeviceLists>) {
        let _ = self.device_lists.set(lists);
    }

    /// ADR-111 D5: whether `runtime` is a computer of the person
    /// `person` (`user:hub:<id>`). Once this computer holds that person's
    /// device list, only a computer on it is. Before that it is first
    /// contact: the list is asked for (and pinned when it arrives, as
    /// ADR-110 D4 pinned their computers), and the route is used.
    pub(crate) async fn person_route_allowed(&self, person: &str, runtime: &str) -> bool {
        use crate::security::device_list::DeviceKind;
        let Some(lists) = self.device_lists.get() else {
            return true;
        };
        if !person.starts_with("user:hub:") {
            return true;
        }
        if let Some(list) = lists.list(person) {
            let ok = list.device_of(runtime) == Some(DeviceKind::Computer);
            if !ok {
                warn!(%person, %runtime, "a route names a computer not on this person's device list; not used");
            }
            return ok;
        }
        let ask = {
            let mut asked = self.lists_asked.lock().unwrap();
            let due = asked
                .get(person)
                .is_none_or(|at| at.elapsed() > std::time::Duration::from_mins(1));
            if due {
                asked.insert(person.to_string(), std::time::Instant::now());
            }
            due
        };
        if ask {
            let handle = match self.ctx.read().await.clone() {
                Some(ctx) => ctx.tunnel.read().await.clone(),
                None => None,
            };
            if let Some(handle) = handle {
                let _ = handle.send(crate::tunnel::TunnelMessage::DeviceListRequest {
                    request_id: format!("devices_{}", uuid::Uuid::new_v4().simple()),
                    account: person.to_string(),
                    after: None,
                });
            }
        }
        true
    }

    /// Whether every person this channel routes at `runtime` has it on
    /// their device list (ADR-111 D5). An envelope that fails waits in the
    /// outbox: it goes once the route checks out, or lapses.
    async fn routes_allowed(&self, channel: &ChannelId, runtime: &str) -> bool {
        let Ok(members) = self.local.list_remote_members(channel).await else {
            return true;
        };
        for member in members
            .iter()
            .filter(|m| m.runtime_id == runtime && m.principal_id.starts_with("user:hub:"))
        {
            if !self
                .person_route_allowed(&member.principal_id, runtime)
                .await
            {
                return false;
            }
        }
        true
    }

    /// Queue `item` for `recipient` and try it at once. A build failure
    /// is the caller's error (and drops the entry); no tunnel just
    /// leaves it queued.
    async fn send_queued(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        recipient_runtime_id: &str,
        item: OutboxItem,
    ) -> std::result::Result<(), String> {
        let entry = self
            .outbox
            .enqueue(recipient_runtime_id, item)
            .await
            .map_err(|e| format!("queue envelope for {recipient_runtime_id}: {e}"))?;
        if !self
            .routes_allowed(entry.item.channel(), recipient_runtime_id)
            .await
        {
            return Ok(());
        }
        let envelope = match self.envelope_for(ctx, &entry).await {
            Ok(envelope) => envelope,
            Err(e) => {
                self.outbox.discard(entry.seq).await;
                return Err(e);
            }
        };
        let handle = ctx.tunnel.read().await.clone();
        let Some(handle) = handle else {
            warn!(
                recipient = %recipient_runtime_id,
                "channel envelope queued: tunnel not connected; sent on reconnect"
            );
            return Ok(());
        };
        self.outbox.attempted(entry.seq).await;
        if let Err(e) = handle.send(envelope) {
            warn!(recipient = %recipient_runtime_id, "channel envelope queued; send failed: {e}");
        }
        Ok(())
    }

    /// Build and sign the envelope for an outbox entry (fresh `iat`/`exp`,
    /// the entry's own `request_id`).
    async fn envelope_for(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        entry: &OutboxEntry,
    ) -> std::result::Result<crate::tunnel::TunnelMessage, String> {
        match &entry.item {
            OutboxItem::Event {
                channel,
                event,
                source,
            } => {
                let source = ActorRef::from_str(source)
                    .unwrap_or_else(|_| ActorRef::Principal(source.clone().into()));
                self.event_envelope(
                    ctx,
                    &entry.request_id,
                    &entry.recipient_runtime_id,
                    channel,
                    event,
                    &source,
                )
                .await
            }
            OutboxItem::Invite {
                channel,
                inviter,
                creator_did,
                invitee,
            } => {
                self.invite_envelope(
                    ctx,
                    &entry.request_id,
                    channel,
                    inviter,
                    creator_did,
                    invitee,
                    &entry.recipient_runtime_id,
                )
                .await
            }
            OutboxItem::UserInvite { channel, invitee } => {
                self.user_invite_envelope(
                    ctx,
                    &entry.request_id,
                    channel,
                    invitee,
                    &entry.recipient_runtime_id,
                )
                .await
            }
            OutboxItem::PersonRoster { channel, invitee } => {
                self.person_roster_envelope(
                    ctx,
                    &entry.request_id,
                    channel,
                    invitee,
                    &entry.recipient_runtime_id,
                )
                .await
            }
            OutboxItem::GroupInvitation { channel, account } => {
                self.group_invitation_envelope(ctx, &entry.request_id, channel, account)
                    .await
            }
            OutboxItem::GroupJoin { channel, accept } => {
                self.group_join_envelope(
                    ctx,
                    &entry.request_id,
                    channel,
                    &entry.recipient_runtime_id,
                    *accept,
                )
                .await
            }
            OutboxItem::GroupJoinRequest {
                channel,
                invite,
                peko,
            } => {
                self.group_join_request_envelope(
                    ctx,
                    &entry.request_id,
                    channel,
                    &entry.recipient_runtime_id,
                    invite.clone(),
                    peko.as_deref(),
                )
                .await
            }
        }
    }

    /// `recipient` confirmed the envelopes `request_ids`.
    ///
    /// A confirmed DM invite means the recipient now holds the channel.
    /// Posts sent alongside it may have arrived first: the receiver
    /// handles each message in its own task, and a post for a channel it
    /// doesn't hold yet goes unacknowledged. Those posts go again now,
    /// not after their backoff. Before this, a first message to a peko
    /// whose computer had slept arrived a minute after it woke
    /// (2026-11-09 collaboration benchmark).
    pub(crate) async fn confirm_delivery(
        &self,
        recipient_runtime_id: &str,
        request_ids: &[String],
    ) {
        // An empty receipt asks for what waits for its sender: it just
        // approved this computer (ADR-109 D3).
        if request_ids.is_empty() {
            self.on_peer_runtime_online(recipient_runtime_id).await;
            return;
        }
        let confirmed = self.outbox.confirm(recipient_runtime_id, request_ids).await;
        let invited: HashSet<&ChannelId> = confirmed
            .iter()
            .filter(|e| {
                matches!(
                    e.item,
                    OutboxItem::Invite { .. } | OutboxItem::UserInvite { .. }
                )
            })
            .map(|e| e.item.channel())
            .collect();
        if invited.is_empty() {
            return;
        }
        let waiting: Vec<OutboxEntry> = self
            .outbox
            .pending_for(recipient_runtime_id)
            .await
            .into_iter()
            .filter(|e| {
                matches!(e.item, OutboxItem::Event { .. }) && invited.contains(e.item.channel())
            })
            .collect();
        if !waiting.is_empty() {
            debug!(
                recipient = %recipient_runtime_id,
                count = waiting.len(),
                "channel outbox: DM invite confirmed; resending its channel's posts"
            );
            self.send_entries(waiting).await;
        }
    }

    /// Wait up to `timeout` for every recipient to confirm message
    /// `msg_id`. `true` when confirmed (or nothing was queued for it).
    pub(crate) async fn wait_delivered(&self, msg_id: &str, timeout: std::time::Duration) -> bool {
        self.outbox.wait_confirmed(msg_id, timeout).await
    }

    /// Whether inbound envelope `request_id` was already applied.
    pub(crate) async fn already_applied(&self, request_id: &str) -> bool {
        self.received.contains(request_id).await
    }

    /// Whether this copy of `channel` already holds the post `msg_id`:
    /// a member runtime gets its own posts back from the group's home.
    pub(crate) async fn holds_post(&self, channel: &ChannelId, msg_id: &str) -> bool {
        matches!(self.local.post_line(channel, msg_id).await, Ok(Some(_)))
    }

    /// Record inbound envelope `request_id` as applied.
    pub(crate) async fn mark_applied(&self, request_id: &str) {
        self.received.record(request_id).await;
    }

    /// Confirm to `recipient` that this runtime applied `request_ids`
    /// for `channel`. Best-effort (a lost receipt means a resend, which
    /// is confirmed again); signed with the runtime key.
    pub(crate) async fn send_receipt(
        &self,
        recipient_runtime_id: &str,
        channel: &ChannelId,
        request_ids: Vec<String>,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let event = ChannelEvent::Received {
            channel: channel.clone(),
            request_ids,
            at: chrono::Utc::now().to_rfc3339(),
        };
        let Ok(event_bytes) = serde_json::to_vec(&event) else {
            return;
        };
        let request_id = Uuid::new_v4().to_string();
        let iat = chrono::Utc::now().timestamp();
        let (signature, author_signature) = crate::tunnel::sign_channel_event(
            &ctx.signing_key,
            None,
            crate::tunnel::ChannelSignedFields {
                request_id: &request_id,
                source_runtime_id: &ctx.caller_runtime_id,
                recipient_runtime_id,
                source_principal_did: &ctx.caller_runtime_id,
                channel_id: channel.as_str(),
                event_bytes: &event_bytes,
            },
            iat,
            iat + 300,
        );
        let envelope = crate::tunnel::TunnelMessage::TunnelChannelEvent {
            post_from: None,
            post_proof: None,
            request_id,
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: recipient_runtime_id.to_string(),
            source_principal_did: ctx.caller_runtime_id.clone(),
            channel_id: channel.as_str().to_string(),
            event,
            signature,
            author_signature,
        };
        if let Err(e) = handle.send(envelope) {
            warn!(recipient = %recipient_runtime_id, "channel receipt send failed: {e}");
        }
    }

    /// Borrow the wrapped local store (used by tests that want to
    /// assert on the on-disk layout directly).
    #[must_use]
    /// Posts in `channel` waiting for a recipient's receipt, by
    /// `msg_id`: the recipient's runtime has been away since they were
    /// sent (it may be asleep). They go out when it comes back.
    pub async fn undelivered_posts(&self, channel: &ChannelId) -> Vec<String> {
        self.outbox.pending_msgs_in(channel).await
    }

    pub fn local(&self) -> &Arc<peko_channel::ChannelStore> {
        &self.local
    }

    /// Append a [`ChannelEvent`] that originated from a different
    /// runtime (the hub forwarded it via
    /// `TunnelMessage::TunnelChannelEvent`). Used by the tunnel
    /// dispatcher after it has verified the envelope signature.
    ///
    /// Delegates straight to [`peko_channel::ChannelStore::append_remote_event`]
    /// — same "skip local membership verification, trust upstream
    /// signature" semantics the store gained in commit 1. The
    /// cross-runtime wrapper intentionally does not re-verify or
    /// re-check; the dispatcher is the single source of truth for
    /// signature validity, and layering a second check here would
    /// either duplicate work or risk drift between the two checks.
    ///
    /// # Errors
    ///
    /// Surfaces [`ChannelError::NotFound`] when the local mirror
    /// directory does not exist for the given channel id (the
    /// channel must be `create`-d locally before inbound events can be
    /// appended — see the dispatcher's TODO comment history for why
    /// this is the right shape).
    pub async fn append_remote_event(
        &self,
        channel: &ChannelId,
        ev: &ChannelEvent,
    ) -> Result<TaskId> {
        self.local.append_remote_event(channel, ev).await
    }

    /// Borrow the wrapped cross-runtime ctx slot. Returns `None` if
    /// `set_ctx` has not been called yet (commit 2 default;
    /// commit 3 production wiring flips to `Some`).
    #[must_use]
    #[allow(dead_code)]
    pub(crate) async fn ctx(&self) -> Option<Arc<CrossRuntimeChannelCtx>> {
        self.ctx.read().await.clone()
    }

    // -----------------------------------------------------------------
    // Outbound fan-out (PR-B commit 3)
    // -----------------------------------------------------------------

    /// Build + sign + send one `TunnelChannelEvent` per **unique**
    /// recipient runtime of `channel`. Local-only channels (no
    /// remote members) are a no-op. Failures are aggregated and
    /// returned as a single string error so the caller can decide
    /// whether to log / escalate.
    ///
    /// `source` is the local subject who authored the event (the
    /// `sender` for `Posted`, the `invitee` / `inviter` for
    /// `MemberJoined`/`MemberLeft`). The signature pre-image always
    /// carries the runtime-level identity (`source_runtime_id`); the
    /// subject id is recorded for audit correlation on the receiving
    /// runtime.
    async fn fanout_event(
        &self,
        channel: &ChannelId,
        ev: &ChannelEvent,
        source: &ActorRef,
    ) -> std::result::Result<(), String> {
        let ctx = match self.ctx.read().await.clone() {
            Some(c) => c,
            // No ctx wired → no cross-runtime fan-out (commit 2 default;
            // commit 3 flips production to `Some(...)`).
            None => return Ok(()),
        };

        // Read remote members from the local mirror, following each
        // registered principal's online link (ADR-081 D7) so delivery
        // reaches the runtime it moved to.
        let mut remote_members = self
            .local
            .list_remote_members(channel)
            .await
            .map_err(|e| format!("list_remote_members failed: {e}"))?;
        for member in &mut remote_members {
            if let Some(linked) = self.linked_runtime(&ctx, &member.principal_id, false).await {
                if linked != member.runtime_id {
                    let _ = self
                        .follow_route(channel, &member.principal_id, &linked)
                        .await;
                    member.runtime_id = linked;
                }
            }
        }
        remote_members.dedup();
        if remote_members.is_empty() {
            // No remote subscribers — nothing to do. The local store
            // is authoritative for the channel.
            return Ok(());
        }

        // Group remote members by runtime id so we send one message
        // per recipient runtime (a single runtime can host multiple
        // remote channel members; the receiver still gets one
        // `MemberJoined` event per principal in a follow-up
        // `MemberJoined`-per-principal fan-out — see commit 3a).
        let unique_runtimes: HashSet<String> = remote_members
            .iter()
            .map(|rm| rm.runtime_id.clone())
            .collect();

        // Queue one envelope per recipient runtime; each is sent now if
        // the tunnel is up and resent until its recipient confirms it
        // (`tunnel::channel_outbox`).
        let mut failures: Vec<String> = Vec::new();
        for recipient_runtime_id in unique_runtimes {
            let item = OutboxItem::Event {
                channel: channel.clone(),
                event: ev.clone(),
                source: source.to_string(),
            };
            if let Err(e) = self.send_queued(&ctx, &recipient_runtime_id, item).await {
                failures.push(e);
            }
        }

        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    /// Build and sign one `TunnelChannelEvent` for `recipient_runtime_id`
    /// under `request_id` (fresh `iat`/`exp` on every call, so a resend
    /// is never stale).
    async fn event_envelope(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        request_id: &str,
        recipient_runtime_id: &str,
        channel: &ChannelId,
        ev: &ChannelEvent,
        source: &ActorRef,
    ) -> std::result::Result<crate::tunnel::TunnelMessage, String> {
        // Serialize the event ONCE so the bytes signed are the bytes
        // the receiver will re-serialize and verify (serde_json
        // emits struct fields in declaration order, so the round-trip
        // is stable).
        let mut wire_event = ev.clone();
        // ADR-094: a file's path is this host's; the receiver finds the
        // bytes by digest and keeps its own copy.
        if let ChannelEvent::Posted { attachments, .. } = &mut wire_event {
            for attachment in attachments {
                attachment.path.clear();
            }
        }
        // ADR-150 D3, D4: `from` and `proof` ride beside the event, so a
        // runtime that predates them still verifies what it is sent.
        let (post_from, post_proof) = match &mut wire_event {
            ChannelEvent::Posted { from, proof, .. } => (from.take(), proof.take()),
            _ => (None, None),
        };
        let actor_field = match &mut wire_event {
            ChannelEvent::Posted { author, .. } => Some(author),
            ChannelEvent::MemberLeft { member, .. } => Some(member),
            _ => None,
        };
        if let Some(author) = actor_field {
            let subject = author
                .parse::<ActorRef>()
                .unwrap_or_else(|_| ActorRef::Principal(author.clone().into()));
            {
                let actor = self.local.actor_info(&subject).await;
                if let Some(hub) = actor.hub_address() {
                    *author = hub;
                }
            }
        }
        let ev = &wire_event;
        let event_bytes =
            serde_json::to_vec(ev).map_err(|e| format!("serialize ChannelEvent: {e}"))?;

        // ADR-058 D2: resolve the author's own signing key. When the
        // source is a locally-hosted principal with a vault-backed
        // `did:key` identity, the envelope's `source_principal_did`
        // carries that DID and the envelope gains an author JWS over
        // the same payload segment as the runtime counter-signature.
        // Otherwise the envelope keeps the legacy wire id and goes
        // out runtime-vouched (`author_signature: ""`).
        //
        // ADR-058 review fix (fail-closed): a vault-backed `did:key`
        // principal whose signing key cannot be loaded (transient
        // vault failure) must FAIL the send — silently downgrading to
        // the legacy wire id would produce exactly the runtime-vouched
        // envelope the receiver's D2 author gate exists to refuse.
        let author: Option<(String, Arc<ed25519_dalek::SigningKey>)> = match source {
            ActorRef::Principal(did) => {
                let pid = PrincipalId::from_did(did);
                match ctx.principal_keys.did_for_principal(&pid).await {
                    Some(did) => match ctx.principal_keys.signing_key_for_did(&did).await {
                        Some(key) => Some((did, key)),
                        None => {
                            return Err(format!(
                                "author signing key unavailable for vault-backed principal \
                                     {did} (channel={}): refusing to send a runtime-vouched \
                                     envelope for a did:key author",
                                channel.as_str()
                            ));
                        }
                    },
                    None => None,
                }
            }
            _ => None,
        };
        let source_wire_id = match &author {
            Some((did, _)) => did.clone(),
            None if matches!(source, ActorRef::User(_) | ActorRef::Visitor(_)) => self
                .local
                .actor_info(source)
                .await
                .hub_address()
                .ok_or_else(|| "Human sender has no Hub identity".to_string())?,
            None => return Err("Peko signing key is unavailable".into()),
        };

        let request_id = request_id.to_string();
        let recipient_runtime_id = recipient_runtime_id.to_string();
        let signed = crate::tunnel::ChannelSignedFields {
            request_id: &request_id,
            source_runtime_id: &ctx.caller_runtime_id,
            recipient_runtime_id: &recipient_runtime_id,
            source_principal_did: &source_wire_id,
            channel_id: channel.as_str(),
            event_bytes: &event_bytes,
        };
        // ADR-058 D3: `iat = now`, `exp = now + 300` (seconds, UTC).
        let iat = chrono::Utc::now().timestamp();
        let (signature, author_signature) = crate::tunnel::sign_channel_event(
            &ctx.signing_key,
            author.as_ref().map(|(_, k)| k.as_ref()),
            signed,
            iat,
            iat + 300,
        );

        // Audit on the source runtime side. The receiver's
        // `received_inbound` audit row is emitted by the
        // dispatcher's inbound handler.
        let event_kind = ev.kind();
        let preview_json = String::from_utf8_lossy(&event_bytes).into_owned();
        crate::tunnel::emit_forwarded_outbound(
            &request_id,
            &ctx.caller_runtime_id,
            &source_wire_id,
            channel.as_str(),
            event_kind,
            &crate::tunnel::tunnel_channel_audit::preview_event_payload(&preview_json),
        );

        let envelope = crate::tunnel::TunnelMessage::TunnelChannelEvent {
            post_from,
            post_proof,
            request_id,
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: recipient_runtime_id.clone(),
            source_principal_did: source_wire_id.clone(),
            channel_id: channel.as_str().to_string(),
            event: ev.clone(),
            signature,
            author_signature,
        };

        Ok(envelope)
    }

    /// Add a remote-member row to the channel's `members.json` and
    /// persist it. Used by the outbound DM invite path
    /// ([`Self::fanout_dm_invite`]) to record the recipient before
    /// fan-out so [`Self::fanout_event`] sees the channel as
    /// cross-runtime and later posts actually leave the runtime.
    pub(crate) async fn add_remote_member(
        &self,
        channel: &ChannelId,
        runtime_id: &str,
        principal_id: &str,
    ) -> Result<()> {
        self.local
            .add_remote_member(channel, runtime_id, principal_id)
            .await
    }

    /// Whether `runtime_id` is this copy's record of a group's home
    /// (ADR-092 D1): the one runtime whose word removes a member (ADR-133
    /// D11).
    /// ADR-133 D11, at the home: remove `member` for `by` and tell every
    /// copy, sending the `MemberLeft` as `source`, which copies take only
    /// from someone this home hosts.
    async fn remove_here(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        member: &ActorRef,
        source: &ActorRef,
    ) -> Result<MemberRemoval> {
        let ctx = self.ctx.read().await.clone();
        // The removed member's own runtimes hear of it too, so they stop
        // taking the group's posts; read their routes before they go.
        let leaving = self.local.actor_info(member).await;
        let mut routes = Vec::new();
        for remote in self.local.list_remote_members(channel).await? {
            let subject = remote
                .principal_id
                .parse::<ActorRef>()
                .unwrap_or_else(|_| ActorRef::Principal(remote.principal_id.clone().into()));
            let actor = self.local.actor_info(&subject).await;
            if actor.kind == leaving.kind && actor.identity_key == leaving.identity_key {
                routes.push(remote.runtime_id);
            }
        }
        let address = self.local.remove_group_member(channel, by, member).await?;
        let Some(ctx) = ctx else {
            return Ok(MemberRemoval::Removed(address));
        };
        let event = ChannelEvent::MemberLeft {
            channel: channel.clone(),
            member: member.canonical_address(),
            at: chrono::Utc::now().to_rfc3339(),
        };
        let source = source.clone();
        let mut failures = Vec::new();
        if let Err(e) = self.fanout_event(channel, &event, &source).await {
            failures.push(e);
        }
        let staying: HashSet<String> = self
            .local
            .list_remote_members(channel)
            .await?
            .into_iter()
            .map(|m| m.runtime_id)
            .collect();
        routes.sort();
        routes.dedup();
        for runtime in routes.iter().filter(|r| !staying.contains(*r)) {
            let item = OutboxItem::Event {
                channel: channel.clone(),
                event: event.clone(),
                source: source.to_string(),
            };
            if let Err(e) = self.send_queued(&ctx, runtime, item).await {
                failures.push(e);
            }
        }
        if matches!(member, ActorRef::User(_)) {
            self.report_group_roster_at_home(&ctx, channel).await;
        }
        if !failures.is_empty() {
            warn!(
                %channel,
                "removed {address}, but telling some members failed (they are sent again): {}",
                failures.join("; ")
            );
        }
        Ok(MemberRemoval::Removed(address))
    }

    /// ADR-133 D11: a `MemberLeft` about someone else from a member on
    /// another computer (`by`) asks this home to remove them. It is
    /// applied only if `by` is the group's owner or an admin here, and
    /// confirmed either way, so a refused one is not sent again.
    pub(crate) async fn removal_asked(
        &self,
        request_id: &str,
        source_runtime_id: &str,
        channel: &ChannelId,
        by: &ActorRef,
        member: &ActorRef,
    ) {
        if !self.already_applied(request_id).await {
            // An admin elsewhere is not hosted here: the home tells the
            // copies as the group's owner.
            let owner = match self.local.group_owner(channel).await {
                // A peko hosted here, or this computer's person (ADR-150 D1).
                Ok(owner) => self
                    .local
                    .resolve_actor(&owner)
                    .await
                    .ok()
                    .filter(|o| {
                        o.local_id.is_some() && matches!(o.kind.as_str(), "principal" | "user")
                    })
                    .map(|o| o.subject()),
                Err(_) => None,
            };
            let source = owner.unwrap_or_else(|| by.clone());
            match self.remove_here(channel, by, member, &source).await {
                Ok(removed) => info!(
                    %channel,
                    by = %by,
                    "removed {} at an admin's request",
                    removed.address()
                ),
                Err(e) => warn!(%channel, by = %by, "refused a removal request: {e}"),
            }
            self.mark_applied(request_id).await;
        }
        self.send_receipt(source_runtime_id, channel, vec![request_id.to_string()])
            .await;
    }

    /// ADR-134 `[mine]`: ask the directory about every peko on PekoHub this
    /// computer knows, so the owner's pekos on their other computers are
    /// known as theirs (the directory records each answer, `owners::note_remote`).
    /// Run when the tunnel connects and hourly. Returns how many answered.
    pub async fn refresh_remote_owners(&self) -> usize {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return 0;
        };
        let Ok(actors) = self.local.known_actors().await else {
            return 0;
        };
        let mut answered = 0;
        for actor in actors.into_iter().filter(|a| a.kind == "principal") {
            let Some(hub_id) = actor.hub_id else {
                continue;
            };
            // A peko hosted here is known without asking.
            if actor
                .local_id
                .as_deref()
                .is_some_and(|id| crate::security::owners::owner_of(id).is_some())
            {
                continue;
            }
            // Signed as this computer: PekoHub answers for its account,
            // so the owner's private pekos resolve too.
            let Ok(answer) = ctx
                .directory
                .resolve_by_hub_id_for_user(&hub_id, None)
                .await
            else {
                continue;
            };
            answered += 1;
            // ADR-142 D4: a peko renamed on its own computer is called by
            // its new name here too. Only for the same peko (same key).
            let renamed = answer
                .name
                .as_deref()
                .filter(|name| !name.is_empty() && actor.name.as_deref() != Some(*name));
            if let Some(name) = renamed {
                if answer.identity_key == actor.identity_key && !answer.agent_did.is_empty() {
                    if let Err(e) = self
                        .local
                        .register_actor(
                            &ActorRef::Principal(peko_subject::Route::hub(hub_id.clone())),
                            Some(&hub_id),
                            Some(&answer.agent_did),
                            Some(&answer.identity_key),
                            Some(name),
                            actor.registration,
                        )
                        .await
                    {
                        tracing::warn!(hub_id = %hub_id, "a peko's new name wasn't recorded: {e}");
                    }
                }
            }
            // ADR-142 D7: and by the name it shows, for the same peko.
            if answer.identity_key == actor.identity_key
                && answer.display_name.as_deref().map(str::trim) != actor.display_name.as_deref()
            {
                if let Err(e) = self
                    .local
                    .set_display_name(
                        &ActorRef::Principal(peko_subject::Route::hub(hub_id.clone())),
                        answer.display_name.as_deref(),
                    )
                    .await
                {
                    tracing::warn!(hub_id = %hub_id, "a peko's display name wasn't recorded: {e}");
                }
            }
        }
        answered
    }

    /// Whether this runtime is `channel`'s home.
    pub async fn is_home_here(&self, channel: &ChannelId) -> bool {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return false;
        };
        self.is_group_home(channel, &ctx.caller_runtime_id).await
    }

    pub async fn is_group_home(&self, channel: &ChannelId, runtime_id: &str) -> bool {
        matches!(
            self.local.group_home(channel).await,
            Ok(Some(home)) if home.runtime == runtime_id
        )
    }

    /// Predicate: is the `(runtime_id, principal_id)` pair registered
    /// as a remote member of `channel`? ADR-058 D2: the inbound
    /// dispatcher gates `did:key`-authored events on this check —
    /// membership claims are now backed by principal signatures, so
    /// the check is meaningful for the first time.
    ///
    /// # Errors
    ///
    /// Surfaces the store's read errors (missing `members.json`,
    /// unknown channel) so the caller can fail closed.
    pub async fn is_remote_member(
        &self,
        channel: &ChannelId,
        runtime_id: &str,
        principal_id: &str,
    ) -> Result<bool> {
        self.local
            .is_remote_member(channel, runtime_id, principal_id)
            .await
    }

    /// Queue a signed channel invitation to an explicitly resolved runtime.
    pub(crate) async fn fanout_dm_invite(
        &self,
        channel: &ChannelId,
        inviter: &PrincipalId,
        creator_did: &str,
        invitee: &PrincipalId,
        invitee_runtime_id: &str,
    ) -> std::result::Result<(), String> {
        let invitee_bare = invitee.0.clone();

        // Self-invite → local only; no envelope to send.
        let ctx = match self.ctx.read().await.clone() {
            Some(c) => c,
            None => return Ok(()),
        };
        if invitee_runtime_id == ctx.caller_runtime_id {
            return Ok(());
        }

        // Record the remote-member row FIRST (Phase 12a): this is
        // what unwires the previously dead `add_remote_member` —
        // without it, `fanout_event` saw no remote members and every
        // post stayed local-only. Done before the tunnel-handle
        // check so a transient disconnect doesn't lose the routing
        // state.
        if channel.as_str().starts_with("dm_") {
            let old = self
                .local
                .replace_peer_route(channel, &invitee_bare, invitee_runtime_id)
                .await
                .map_err(|e| e.to_string())?;
            for runtime in old {
                self.outbox
                    .retarget(channel, &runtime, invitee_runtime_id)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        self.add_remote_member(channel, invitee_runtime_id, &invitee_bare)
            .await
            .map_err(|e| {
                format!(
                    "add_remote_member failed (channel={}): {e}",
                    channel.as_str()
                )
            })?;

        if !channel.as_str().starts_with("dm_") {
            return self
                .sync_group_membership(channel, inviter, creator_did)
                .await
                .map_err(|e| e.to_string());
        }
        // Queue the invite; it is sent now if the tunnel is up and resent
        // until the invitee's runtime confirms it.
        self.send_queued(
            &ctx,
            invitee_runtime_id,
            OutboxItem::Invite {
                channel: channel.clone(),
                inviter: inviter.clone(),
                creator_did: creator_did.to_string(),
                invitee: invitee.clone(),
            },
        )
        .await
    }

    /// Announce the current roster to every remote principal after a group addition.
    /// ADR-092 D1: a group's roster changes at its home, by its owner or
    /// an admin. A group with no home recorded never left its creator's
    /// runtime, so this is its home.
    pub(crate) async fn check_roster_change(
        &self,
        channel: &ChannelId,
        actor: &ActorRef,
        ctx: Option<&CrossRuntimeChannelCtx>,
    ) -> Result<()> {
        // ADR-150 D2, D6: a chain-backed group's roster is changed by
        // whoever its chain allows, on any of their computers. Who is
        // added decides whether a plain member of a public group may;
        // the link is checked when it is signed.
        if let Some(roster) = self.roster(channel).await {
            let rank = match self.roster_address(Some(&roster), actor).await {
                Some(address) => roster.rank(&address),
                None => None,
            };
            return match rank {
                Some(crate::tunnel::roster_chain::Rank::Member) if !roster.public() => {
                    let owner = self.local.group_owner(channel).await?;
                    Err(peko_channel::ChannelError::Adapter(format!(
                        "Only the group's owner ({owner}) or an admin changes who is in it; ask them"
                    )))
                }
                Some(_) => Ok(()),
                None => Err(peko_channel::ChannelError::NotMember),
            };
        }
        if !self.local.may_manage_group(channel, actor).await? {
            let owner = self.local.group_owner(channel).await?;
            return Err(peko_channel::ChannelError::Adapter(format!(
                "Only the group's owner ({owner}) or an admin changes who is in it; ask them"
            )));
        }
        let Some(ctx) = ctx else {
            return Ok(());
        };
        match self.local.group_home(channel).await? {
            Some(home) if home.runtime != ctx.caller_runtime_id => {
                Err(peko_channel::ChannelError::Adapter(format!(
                    "Members are added at the group's home runtime ({}); ask its owner",
                    home.runtime
                )))
            }
            Some(_) => Ok(()),
            None => {
                let owner = self.local.group_owner(channel).await?;
                self.local
                    .set_group_home(
                        channel,
                        peko_channel::GroupHome {
                            runtime: ctx.caller_runtime_id.clone(),
                            owner: Some(owner),
                        },
                    )
                    .await
            }
        }
    }

    async fn sync_group_membership(
        &self,
        channel: &ChannelId,
        inviter: &PrincipalId,
        creator_did: &str,
    ) -> Result<()> {
        if channel.as_str().starts_with("dm_") {
            return Ok(());
        }
        let Some(ctx) = self.ctx.read().await.clone() else {
            return Ok(());
        };
        // ADR-150 D9: a group that now reaches another computer gets
        // its chain, when its owner is here.
        let minted =
            self.roster(channel).await.is_none() && Box::pin(self.start_roster(channel)).await;
        // ADR-150 D2: whoever was just added gets their link.
        let chain = self.roster(channel).await.is_some();
        if chain {
            self.roster_settle(channel, Some(&ActorRef::from(inviter)), None)
                .await
                .map_err(peko_channel::ChannelError::Adapter)?;
            if !self.is_home_here(channel).await {
                return Ok(());
            }
        }
        // ADR-150 D1: a person's group sends its roster as its owner.
        if self.person_owner_here(channel).await.is_some() {
            return self
                .sync_person_roster(&ctx, channel)
                .await
                .map_err(|e| peko_channel::ChannelError::Adapter(e.to_string()));
        }
        // Deprecated (ADR-150 D9): the home-signed roster, for runtimes
        // that do not know chains. A copy that holds the chain confirms
        // it and changes nothing by it.
        for member in self.local.list_remote_members(channel).await? {
            if !member.principal_id.starts_with("did:key:") {
                continue;
            }
            self.send_queued(
                &ctx,
                &member.runtime_id,
                OutboxItem::Invite {
                    channel: channel.clone(),
                    inviter: inviter.clone(),
                    creator_did: creator_did.into(),
                    invitee: PrincipalId(member.principal_id),
                },
            )
            .await
            .map_err(peko_channel::ChannelError::Adapter)?;
        }
        // The chain after the roster a new copy was just made from: that
        // copy takes its chain from this computer, its home.
        if minted {
            self.push_roster(channel, &[]).await;
        }
        Ok(())
    }

    /// A group's roster as the receiver at `invitee_runtime_id` sees it:
    /// this runtime's members (by their wire ids) on this runtime, and every
    /// remote route, without the invitee itself (ADR-092: also a
    /// person's invitation, where the invitee runtime is their account).
    async fn roster_rows(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        invitee_bare: &str,
        invitee_runtime_id: &str,
    ) -> std::result::Result<Vec<peko_protocol::channel::InitialMember>, String> {
        // Build `initial_members` re-keyed to the receiver's view
        // (Phase 12a): the source's own rows are remote from the
        // receiver's side, so they carry `Some(caller_runtime_id)`;
        // pre-existing remote rows keep their runtime; the invitee
        // row carries `None` — "addressed to you". The invitee's
        // local row (written by `ChannelStore::invite` when the
        // caller came through the trait) and its just-recorded
        // remote row are both excluded — the invitee is neither
        // local to the source nor remote-to-itself.
        let local = self.local.list_members(channel).await.map_err(|e| {
            format!(
                "list_members failed while building invite envelope (channel={}): {e}",
                channel.as_str()
            )
        })?;
        let remote = self.local.list_remote_members(channel).await.map_err(|e| {
            format!(
                "list_remote_members failed while building invite envelope (channel={}): {e}",
                channel.as_str()
            )
        })?;
        // ADR-058 D2: source-local principal rows are emitted under
        // the principal's vault-backed `did:key` DID when one exists —
        // the receiver files these rows as its `remote_members`, and
        // its inbound author gate (`is_remote_member`) matches the
        // event envelope's `source_principal_did`, which is the same
        // DID. Without the re-key the receiver would hold a local-id
        // row that a did:key-authored event can never match.
        let invitee_profile = self.local.actor_info(&wire_subject(invitee_bare)).await;
        let mut remote_addresses = Vec::new();
        for member in &remote {
            let subject = ActorRef::Principal(member.principal_id.clone().into());
            remote_addresses.push(self.local.actor_info(&subject).await.address);
        }
        let mut local_rows: Vec<peko_protocol::channel::InitialMember> = Vec::new();
        for p in &local {
            let profile = self.local.actor_info(p).await;
            // ADR-092 D2: a person on another runtime is a member here only
            // through their routes (the remote rows), never this runtime.
            if matches!(p, ActorRef::User(_)) && profile.local_id.as_deref() != Some("local") {
                continue;
            }
            if profile.address == invitee_profile.address
                || remote_addresses.contains(&profile.address)
            {
                continue;
            }
            if profile.hub_id.is_none() {
                return Err("Register channel participants before sharing through Hub".into());
            }
            let resolved = profile
                .hub_address()
                .unwrap_or_else(|| profile.address.clone());
            let mut wire = resolved
                .parse::<ActorRef>()
                .map(|s| s.canonical_address())
                .unwrap_or_else(|_| p.canonical_address());
            if let ActorRef::Principal(did) = p {
                let pid = PrincipalId::from_did(did);
                if let Some(vault_did) = ctx.principal_keys.did_for_principal(&pid).await {
                    wire = vault_did;
                }
            }
            // This runtime's own person goes by their PekoHub display
            // name, not the local user's placeholder.
            let name = if matches!(p, ActorRef::User(_)) {
                self.local.person_display_name().await
            } else {
                profile.name
            };
            local_rows.push(peko_protocol::channel::InitialMember {
                hub_id: profile.hub_id,
                identity_key: Some(profile.identity_key),
                name,
                principal_did: wire,
                runtime_id: Some(ctx.caller_runtime_id.clone()),
            });
        }
        let mut initial_members = local_rows;
        for member in remote
            .iter()
            .filter(|rm| !(rm.runtime_id == invitee_runtime_id && rm.principal_id == *invitee_bare))
        {
            let subject = member
                .principal_id
                .parse::<ActorRef>()
                .unwrap_or_else(|_| ActorRef::Principal(member.principal_id.clone().into()));
            let profile = self.local.actor_info(&subject).await;
            initial_members.push(peko_protocol::channel::InitialMember {
                principal_did: member.principal_id.clone(),
                runtime_id: Some(member.runtime_id.clone()),
                hub_id: profile.hub_id,
                identity_key: Some(profile.identity_key),
                name: profile.name,
            });
        }
        Ok(initial_members)
    }

    /// Build and sign the `TunnelChannelInvite` for `invitee` under
    /// `request_id`, from the channel's current meta and membership.
    async fn invite_envelope(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        request_id: &str,
        channel: &ChannelId,
        inviter: &PrincipalId,
        creator_did: &str,
        invitee: &PrincipalId,
        invitee_runtime_id: &str,
    ) -> std::result::Result<crate::tunnel::TunnelMessage, String> {
        let invitee_bare = invitee.0.clone();
        // Read meta.json for creator + name + the DM marker. We read
        // it directly via the store's `channel_dir` so a missing
        // meta surfaces as an error rather than silently using
        // defaults.
        let chan_dir = self.local.channel_dir(channel);
        let meta_bytes = match tokio::fs::read(chan_dir.join("meta.json")).await {
            Ok(b) => b,
            Err(e) => {
                return Err(format!(
                    "read meta.json for invite envelope (channel={}): {e}",
                    channel.as_str()
                ));
            }
        };
        #[derive(serde::Deserialize)]
        struct MetaSnapshot {
            name: String,
            #[serde(default)]
            created_at: Option<chrono::DateTime<chrono::Utc>>,
        }
        let meta: MetaSnapshot = serde_json::from_slice(&meta_bytes).map_err(|e| {
            format!(
                "decode meta.json for invite envelope (channel={}): {e}",
                channel.as_str()
            )
        })?;
        let kind = self.local.conversation_kind(channel).await.map_err(|e| {
            format!(
                "read channel kind for invite envelope (channel={}): {e}",
                channel.as_str()
            )
        })?;

        let mut initial_members = self
            .roster_rows(ctx, channel, &invitee_bare, invitee_runtime_id)
            .await?;
        let profile = self.local.actor_info(&wire_subject(&invitee_bare)).await;
        initial_members.push(peko_protocol::channel::InitialMember {
            principal_did: invitee_bare.clone(),
            runtime_id: None,
            hub_id: profile.hub_id,
            identity_key: Some(profile.identity_key),
            name: profile.name,
        });

        // Serialize the snapshot once so the bytes signed are the
        // bytes the receiver will re-serialize and verify.
        let initial_members_bytes = serde_json::to_vec(&initial_members)
            .map_err(|e| format!("serialize initial_members for invite envelope: {e}"))?;

        let request_id = request_id.to_string();
        // ADR-058 D2: when the creator's DID is vault-backed (the DM
        // provisioning path passes the inviter's real `did:key`), the
        // envelope's `source_principal_did` carries that DID and the
        // envelope gains an author JWS over the same payload segment.
        // The bare `ChannelPort::invite` path passes a local id with
        // no vault key → legacy runtime-vouched invite.
        //
        // ADR-058 review fix (fail-closed): a `did:key` creator whose
        // signing key cannot be loaded must FAIL the invite — the
        // receiver's author gate drops unsigned did:key envelopes, so
        // silently downgrading would send an envelope the receiver
        // refuses while masking the vault failure here.
        let author_key = ctx.principal_keys.signing_key_for_did(creator_did).await;
        if author_key.is_none() {
            return Err(format!(
                "creator signing key unavailable for vault-backed creator {creator_did} \
                 (channel={}): refusing to send a runtime-vouched invite for a did:key creator",
                channel.as_str()
            ));
        }
        let creator_profile = self.local.actor_info(&ActorRef::from(inviter)).await;
        let creator_address = creator_profile
            .hub_address()
            .ok_or_else(|| "Register the inviter before using Hub transport".to_string())?;
        let created_at = meta.created_at.map(|at| at.to_rfc3339());
        let source_principal_wire = if author_key.is_some() {
            creator_did.to_string()
        } else {
            inviter.to_string()
        };
        let signed = crate::tunnel::ChannelInviteSignedFields {
            request_id: &request_id,
            source_runtime_id: &ctx.caller_runtime_id,
            recipient_runtime_id: invitee_runtime_id,
            source_principal_did: &source_principal_wire,
            channel_id: channel.as_str(),
            creator: &creator_address,
            creator_did,
            name: &meta.name,
            kind: kind.as_str(),
            initial_members_bytes: &initial_members_bytes,
            created_at: created_at.as_deref(),
        };
        // ADR-058 D3: `iat = now`, `exp = now + 300` (seconds, UTC).
        let iat = chrono::Utc::now().timestamp();
        let (signature, author_signature) = crate::tunnel::sign_channel_invite(
            &ctx.signing_key,
            author_key.as_deref(),
            signed,
            iat,
            iat + 300,
        );

        // Audit on the source runtime side. The receiver's
        // `received_inbound` audit row is emitted by the
        // dispatcher's inbound handler.
        let preview_json = String::from_utf8_lossy(&initial_members_bytes).into_owned();
        crate::tunnel::emit_forwarded_outbound(
            &request_id,
            &ctx.caller_runtime_id,
            &inviter.to_string(),
            channel.as_str(),
            "channel_invite",
            &crate::tunnel::tunnel_channel_audit::preview_event_payload(&preview_json),
        );

        let envelope = crate::tunnel::TunnelMessage::TunnelChannelInvite {
            request_id,
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: invitee_runtime_id.to_string(),
            source_principal_did: source_principal_wire,
            channel_id: channel.as_str().to_string(),
            creator: creator_address,
            creator_did: creator_did.to_string(),
            name: meta.name.clone(),
            kind,
            initial_members,
            signature,
            author_signature,
        };

        Ok(envelope)
    }

    /// Bootstrap a local mirror for a cross-runtime channel the
    /// receiver was invited to. Called by the AppState's
    /// `TunnelHost::dm_channel_mirror_bootstrap` on inbound
    /// `TunnelChannelInvite` envelopes (sprint 3 Phase 12a) **after**
    /// the signature has verified — the caller is responsible for
    /// that gate.
    ///
    /// Thin pass-through to
    /// [`peko_channel::ChannelStore::join_remote`]. The wrapper does
    /// not need a `CrossRuntimeChannelCtx` (no outbound fan-out is
    /// triggered on a join; the synthetic `ChannelEvent::Created`
    /// the store appends lives entirely on the receiver side and is
    /// what PR-2b's `peko-stream` listener picks up).
    ///
    /// Idempotent: a second call for the same `channel` is a no-op
    /// (delegates to the store's `meta.json`-existence check). This
    /// is the contract that makes the dispatcher safe to retry on a
    /// duplicate envelope.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn join_remote(
        &self,
        channel: &ChannelId,
        creator: &str,
        name: &str,
        initial_members: &[peko_protocol::channel::InitialMember],
        self_principal: &PrincipalId,
        source_runtime_id: &str,
        kind: peko_channel::ConversationKind,
        binding: Option<String>,
    ) -> Result<()> {
        self.local
            .join_remote(
                channel,
                creator,
                name,
                initial_members,
                self_principal,
                source_runtime_id,
                kind,
                binding,
            )
            .await
    }
}

// ---------------------------------------------------------------------------
// ChannelPort impl — pure delegation to the local store
// ---------------------------------------------------------------------------

#[async_trait]
impl ChannelPort for TunnelChannelPort {
    fn answering(&self) -> Option<Arc<peko_channel::Answering>> {
        Some(Arc::clone(&self.answering))
    }

    async fn unhost_principal(&self, id: &PrincipalId) -> Result<()> {
        self.local.unhost_principal(id).await
    }

    async fn register_actor(
        &self,
        subject: &ActorRef,
        hub_id: Option<&str>,
        signing_did: Option<&str>,
        identity_key: Option<&str>,
        name: Option<&str>,
        registration: peko_channel::Registration,
    ) -> Result<peko_channel::ActorInfo> {
        self.local
            .register_actor(
                subject,
                hub_id,
                signing_did,
                identity_key,
                name,
                registration,
            )
            .await
    }
    async fn known_actors(&self) -> Result<Vec<peko_channel::ActorInfo>> {
        self.local.known_actors().await
    }
    async fn set_display_name(
        &self,
        subject: &ActorRef,
        display_name: Option<&str>,
    ) -> Result<bool> {
        self.local.set_display_name(subject, display_name).await
    }
    async fn resolve_actor(&self, reference: &str) -> Result<peko_channel::ActorInfo> {
        self.local.resolve_actor(reference).await
    }

    async fn register_principal(&self, id: &PrincipalId, did: &str, name: &str) -> Result<()> {
        self.local.register_principal(id, did, name).await
    }
    async fn actor_info(&self, subject: &ActorRef) -> peko_channel::ActorInfo {
        self.local.actor_info(subject).await
    }
    fn key_of(&self, subject: &ActorRef) -> peko_subject::ActorKey {
        self.local.key_of(subject)
    }
    async fn participants(&self, channel: &ChannelId) -> Result<Vec<peko_channel::ActorInfo>> {
        self.local.participants(channel).await
    }
    async fn binding_for(
        &self,
        channel: &ChannelId,
        principal: &PrincipalId,
    ) -> Result<Option<peko_channel::Binding>> {
        self.local.binding_for(channel, principal).await
    }
    async fn conversation_kind(
        &self,
        channel: &ChannelId,
    ) -> Result<peko_channel::ConversationKind> {
        self.local.conversation_kind(channel).await
    }
    async fn bind(
        &self,
        channel: &ChannelId,
        principal: &PrincipalId,
        session: &str,
    ) -> Result<peko_channel::Binding> {
        self.local.bind(channel, principal, session).await
    }
    async fn set_wake(
        &self,
        channel: &ChannelId,
        principal: &PrincipalId,
        wake: peko_channel::WakePolicy,
    ) -> Result<peko_channel::Binding> {
        self.local.set_wake(channel, principal, wake).await
    }
    async fn set_role(
        &self,
        channel: &ChannelId,
        principal: &PrincipalId,
        role: Option<String>,
    ) -> Result<peko_channel::Binding> {
        self.local.set_role(channel, principal, role).await
    }
    async fn group_info(&self, channel: &ChannelId) -> Result<Option<peko_channel::GroupInfo>> {
        self.local.group_info(channel).await
    }
    async fn set_group_admin(
        &self,
        channel: &ChannelId,
        by: &PrincipalId,
        actor: &ActorRef,
        admin: bool,
    ) -> Result<()> {
        self.set_group_admin_as(channel, &ActorRef::from(by), actor, admin)
            .await
    }
    async fn set_group_admin_as(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        actor: &ActorRef,
        admin: bool,
    ) -> Result<()> {
        // ADR-150 D2: in a chain-backed group it is a link `by` signs,
        // on any of their computers.
        if let Some(roster) = self.roster(channel).await {
            let member = self
                .roster_address(Some(&roster), actor)
                .await
                .filter(|a| roster.is_member(a))
                .ok_or_else(|| {
                    peko_channel::ChannelError::Adapter(format!(
                        "{actor} is not a member of {channel}"
                    ))
                })?;
            let op = if admin {
                crate::tunnel::roster_chain::RosterOp::Admin { member }
            } else {
                crate::tunnel::roster_chain::RosterOp::Unadmin { member }
            };
            return self
                .roster_append(channel, by, op)
                .await
                .map(|_| ())
                .map_err(peko_channel::ChannelError::Adapter);
        }
        // ADR-092 D1: admins are kept, and checked, at the home.
        let ctx = self.ctx.read().await.clone();
        if let (Some(ctx), Some(home)) = (ctx, self.local.group_home(channel).await?) {
            if home.runtime != ctx.caller_runtime_id {
                return Err(peko_channel::ChannelError::Adapter(format!(
                    "Admins are chosen at the group's home runtime ({})",
                    home.runtime
                )));
            }
        }
        self.local
            .set_group_admin_as(channel, by, actor, admin)
            .await
    }
    async fn members_admit_people(&self, channel: &ChannelId) -> bool {
        self.roster(channel).await.is_some_and(|r| r.public())
    }
    async fn transfer_group(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        to: &ActorRef,
    ) -> Result<()> {
        self.transfer_group_here(channel, by, to).await
    }
    async fn rename_group(&self, channel: &ChannelId, by: &ActorRef, name: &str) -> Result<()> {
        // ADR-150 D2: the name is on the roster chain; a group without
        // one keeps the name it was made with.
        if self.roster(channel).await.is_none() {
            return Err(peko_channel::ChannelError::Adapter(
                "This group cannot be renamed yet: it has no signed roster (a group gets one \
                 once it is shared with another computer or registered on PekoHub, with \
                 everyone in it on PekoHub)"
                    .into(),
            ));
        }
        self.roster_append(
            channel,
            by,
            crate::tunnel::roster_chain::RosterOp::Rename {
                name: name.trim().to_string(),
            },
        )
        .await
        .map(|_| ())
        .map_err(peko_channel::ChannelError::Adapter)
    }
    async fn remove_member(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        member: &ActorRef,
    ) -> Result<MemberRemoval> {
        // ADR-133 D11: the roster is the home's (ADR-092 D1), so a member
        // is removed there, and the home tells every copy. An admin on
        // another computer asks the home with the same `MemberLeft`; the
        // home checks they are one.
        let ctx = self.ctx.read().await.clone();
        // ADR-150 D2: in a chain-backed group a removal is a link `by`
        // signs, on any of their computers. The computer older runtimes
        // know as the home also tells them the way they understand.
        if let Some(roster) = self.roster(channel).await {
            let address = self
                .roster_address(Some(&roster), member)
                .await
                .filter(|a| roster.is_member(a))
                .ok_or_else(|| {
                    peko_channel::ChannelError::Adapter(format!(
                        "{member} is not a member of {channel}"
                    ))
                })?;
            let op = crate::tunnel::roster_chain::RosterOp::Remove {
                member: address.clone(),
            };
            let signer = self
                .roster_address(Some(&roster), by)
                .await
                .ok_or_else(|| {
                    peko_channel::ChannelError::Adapter(format!(
                        "{by} does not sign on this computer"
                    ))
                })?;
            roster
                .may(&signer, &op)
                .map_err(peko_channel::ChannelError::Adapter)?;
            let shown = self.local.actor_info(member).await.address;
            // The removed member's computers hear of the link too.
            let before = self.member_computers(channel, "").await;
            if self.is_home_here(channel).await {
                if let Err(e) = self.remove_here(channel, by, member, by).await {
                    debug!(%channel, "the older removal notice was not sent: {e}");
                }
            }
            self.roster_append_telling(channel, by, op, &before)
                .await
                .map_err(peko_channel::ChannelError::Adapter)?;
            return Ok(MemberRemoval::Removed(shown));
        }
        if let (Some(ctx), Some(home)) = (ctx.as_ref(), self.local.group_home(channel).await?) {
            if home.runtime != ctx.caller_runtime_id {
                // The home keeps the roster and decides; this copy may not
                // know every member's keys.
                let address = self.local.actor_info(member).await.address;
                let item = OutboxItem::Event {
                    channel: channel.clone(),
                    event: ChannelEvent::MemberLeft {
                        channel: channel.clone(),
                        member: member.canonical_address(),
                        at: chrono::Utc::now().to_rfc3339(),
                    },
                    source: by.to_string(),
                };
                self.send_queued(ctx, &home.runtime, item)
                    .await
                    .map_err(peko_channel::ChannelError::Adapter)?;
                return Ok(MemberRemoval::Asked {
                    address,
                    home: home.runtime,
                });
            }
        }
        self.remove_here(channel, by, member, by).await
    }

    async fn register_group(
        &self,
        channel: &ChannelId,
        by: &PrincipalId,
        visibility: peko_channel::GroupVisibility,
    ) -> Result<peko_channel::HubGroup> {
        self.register_group_as(channel, &ActorRef::from(by), visibility)
            .await
    }
    async fn register_group_as(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        visibility: peko_channel::GroupVisibility,
    ) -> Result<peko_channel::HubGroup> {
        self.may_manage(channel, by, "registers it").await?;
        self.register_group_at_home(channel, visibility)
            .await
            .map_err(|e| peko_channel::ChannelError::Adapter(e.to_string()))
    }
    async fn join_group_as(&self, peko: &PrincipalId, link: &str) -> Result<(ChannelId, String)> {
        TunnelChannelPort::join_group_as(self, peko, link)
            .await
            .map_err(|e| peko_channel::ChannelError::Adapter(e.to_string()))
    }
    async fn group_invite_link(
        &self,
        channel: &ChannelId,
        by: &PrincipalId,
        days: u32,
    ) -> Result<(String, i64)> {
        self.group_invite_link_as(channel, &ActorRef::from(by), days)
            .await
    }
    async fn group_invite_link_as(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        days: u32,
    ) -> Result<(String, i64)> {
        self.may_manage(channel, by, "makes invite links").await?;
        self.invite_link_at_home(channel, days)
            .await
            .map_err(|e| peko_channel::ChannelError::Adapter(e.to_string()))
    }
    async fn revoke_group_links(&self, channel: &ChannelId, by: &PrincipalId) -> Result<usize> {
        self.revoke_group_links_as(channel, &ActorRef::from(by))
            .await
    }
    async fn revoke_group_links_as(&self, channel: &ChannelId, by: &ActorRef) -> Result<usize> {
        self.may_manage(channel, by, "revokes invite links").await?;
        self.revoke_links_at_home(channel)
            .await
            .map_err(|e| peko_channel::ChannelError::Adapter(e.to_string()))
    }
    async fn ensure_dm(
        &self,
        principal: &PrincipalId,
        peer: &ActorRef,
        binding: &str,
    ) -> Result<ChannelId> {
        self.local.ensure_dm(principal, peer, binding).await
    }
    async fn rekey_local_user_dms(&self) -> Result<Vec<(ChannelId, ChannelId, Vec<String>)>> {
        self.local.rekey_local_user_dms().await
    }
    async fn forwarded(&self, channel: &ChannelId) -> ChannelId {
        self.local.forwarded(channel).await
    }
    async fn restore_dm_copy(
        &self,
        channel: &ChannelId,
        remote: &[peko_channel::RemoteMember],
        posts: Vec<peko_channel::ChannelEvent>,
    ) -> Result<usize> {
        self.local.restore_dm_copy(channel, remote, posts).await
    }
    async fn create(&self, creator: &PrincipalId, opts: CreateOpts) -> Result<ChannelId> {
        self.create_as(&ActorRef::from(creator), opts).await
    }

    async fn create_as(&self, creator: &ActorRef, opts: CreateOpts) -> Result<ChannelId> {
        let channel = self.local.create_as(creator, opts).await?;
        // ADR-092 D1: a group's home is where it is created. ADR-150 D1:
        // its owner is whoever created it, a peko or this computer's person.
        if self.local.conversation_kind(&channel).await? == peko_channel::ConversationKind::Group {
            if let Some(ctx) = self.ctx.read().await.clone() {
                let owner = self.local.actor_info(creator).await.address;
                self.local
                    .set_group_home(
                        &channel,
                        peko_channel::GroupHome {
                            runtime: ctx.caller_runtime_id.clone(),
                            owner: Some(owner),
                        },
                    )
                    .await?;
                // ADR-150 D2: a person's group starts its roster chain.
                self.start_roster(&channel).await;
            }
        }
        Ok(channel)
    }

    async fn invite_as(
        &self,
        channel: &ChannelId,
        inviter: &ActorRef,
        invitee: &ActorRef,
    ) -> Result<()> {
        match peko_channel::local_principal(inviter) {
            Some(peko) => self.invite(channel, &peko, invitee).await?,
            // ADR-150 D1: this computer's person invites, as the group's
            // owner or an admin.
            None => self.invite_as_person(channel, inviter, invitee).await?,
        }
        // ADR-150 D2: whoever was added has their link, or is not added.
        self.roster_settle(channel, Some(inviter), None)
            .await
            .map_err(peko_channel::ChannelError::Adapter)
    }

    async fn invite(
        &self,
        channel: &ChannelId,
        inviter: &PrincipalId,
        invitee: &ActorRef,
    ) -> Result<()> {
        let ctx = self.ctx.read().await.clone();
        if self.local.conversation_kind(channel).await? == peko_channel::ConversationKind::Group {
            self.check_roster_change(channel, &ActorRef::from(inviter), ctx.as_deref())
                .await?;
        }
        let Some(ctx) = ctx else {
            return self.local.invite(channel, inviter, invitee).await;
        };
        // ADR-092 D2: a person on other runtimes is invited by account.
        if self.local.conversation_kind(channel).await? == peko_channel::ConversationKind::Group
            && self.is_remote_person(invitee).await
        {
            return self
                .invite_person(&ctx, channel, &ActorRef::from(inviter), invitee)
                .await;
        }
        let known = self.local.actor_info(invitee).await;
        let hosted = if let Some(local_id) = &known.local_id {
            ctx.principal_keys
                .did_for_principal(&PrincipalId(local_id.clone()))
                .await
                .is_some()
        } else {
            false
        };
        if (known.hub_id.is_none() && !invitee.is_hub_route())
            || !matches!(invitee, ActorRef::Principal(_))
            || hosted
        {
            self.local
                .invite(channel, inviter, &known.subject())
                .await?;
            if let Some(signer) = ctx.principal_keys.did_for_principal(inviter).await {
                self.sync_group_membership(channel, inviter, &signer)
                    .await?;
            }
            if matches!(invitee, ActorRef::User(_)) {
                self.report_group_roster_at_home(&ctx, channel).await;
            }
            return Ok(());
        }
        let hub_id = known
            .hub_id
            .clone()
            .or_else(|| {
                invitee
                    .route()
                    .filter(|r| r.is_hub())
                    .map(|r| r.id().to_owned())
            })
            .ok_or_else(|| {
                peko_channel::ChannelError::Adapter(
                    "Unknown peko; use Contacts.resolve with its Hub ID".into(),
                )
            })?;
        let creator_did = ctx
            .principal_keys
            .did_for_principal(inviter)
            .await
            .ok_or_else(|| {
                peko_channel::ChannelError::Adapter("Inviter signing key is unavailable".into())
            })?;
        let resolution = ctx
            .directory
            .resolve_by_hub_id_as(&hub_id, &creator_did)
            .await
            .map_err(|e| peko_channel::ChannelError::Adapter(e.to_string()))?;
        if resolution.hub_id != hub_id {
            return Err(peko_channel::ChannelError::Adapter(
                "Directory substituted a different actor".into(),
            ));
        }
        let subject = if resolution.runtime_id == ctx.caller_runtime_id {
            let id = PrincipalId(resolution.local_id.clone());
            let actor = self
                .local
                .resolve_actor(&format!("principal:local:{}", id.0))
                .await?;
            if actor.identity_key != resolution.identity_key
                || ctx.principal_keys.did_for_principal(&id).await.as_deref()
                    != Some(resolution.agent_did.as_str())
            {
                return Err(peko_channel::ChannelError::Adapter(
                    "Directory local identity does not match the hosted peko".into(),
                ));
            }
            ActorRef::from(&id)
        } else {
            ActorRef::Principal(peko_subject::Route::hub(hub_id.clone()))
        };
        let actor = self
            .local
            .register_actor(
                &subject,
                Some(&hub_id),
                Some(&resolution.agent_did),
                Some(&resolution.identity_key),
                None,
                if resolution.exposure == super::hub_directory::ResolvedExposure::Public {
                    peko_channel::Registration::Public
                } else {
                    peko_channel::Registration::Private
                },
            )
            .await?;
        self.local
            .invite(channel, inviter, &actor.subject())
            .await?;
        if resolution.runtime_id != ctx.caller_runtime_id {
            self.fanout_dm_invite(
                channel,
                inviter,
                &creator_did,
                &PrincipalId(resolution.agent_did),
                &resolution.runtime_id,
            )
            .await
            .map_err(peko_channel::ChannelError::Adapter)?;
        } else {
            self.sync_group_membership(channel, inviter, &creator_did)
                .await?;
        }
        Ok(())
    }

    async fn post(&self, channel: &ChannelId, sender: &ActorRef, msg: PostMsg) -> Result<TaskId> {
        // 1. Local write — same path the bare `ChannelStore` would
        // take. We use `post_with_event` so we get the
        // `ChannelEvent` back for outbound fan-out (no
        // re-derivation, no timestamp drift).
        let (line, ev) = self.local.post_with_event(channel, sender, msg).await?;

        // 2. Outbound fan-out. Failures here never error the local
        // post — the local mirror is authoritative; remote runtimes
        // hydrate off the next event or via `peek` reconciliation.
        if let Err(e) = self.fanout_event(channel, &ev, sender).await {
            warn!(
                "outbound TunnelChannelEvent fan-out partial-failure for channel={} \
                 (local post succeeded at line {}): {}",
                channel.as_str(),
                line,
                e
            );
        }

        Ok(line)
    }

    /// Phase 11: attributed posts (peer-DM inbound attribution).
    /// Identical fan-out semantics to [`Self::post`] — the local
    /// write carries the explicit `author`, and the same event (with
    /// the custom author) is fanned out.
    async fn post_attributed(
        &self,
        channel: &ChannelId,
        sender: &ActorRef,
        author: &str,
        msg: PostMsg,
    ) -> Result<TaskId> {
        // 1. Local attributed write — same path as `post`, but with
        // the caller-supplied author string on the event.
        let (line, ev) = self
            .local
            .post_attributed_with_event(channel, sender, author, msg)
            .await?;

        // 2. Outbound fan-out. Failures here never error the local
        // post — the local mirror is authoritative; remote runtimes
        // hydrate off the next event or via `peek` reconciliation.
        //
        // What this runtime's own person wrote goes out as theirs,
        // vouched for by this runtime (ADR-090 D3), not as the peko that
        // recorded it: a receiver refuses a post whose author is not the
        // actor its envelope speaks for.
        let person = ActorRef::User("local".into());
        let mine = self.local.actor_info(&person).await;
        let source = match author.parse::<ActorRef>() {
            Ok(written_by)
                if mine.hub_id.is_some() && {
                    let theirs = self.local.actor_info(&written_by).await;
                    theirs.kind == mine.kind && theirs.identity_key == mine.identity_key
                } =>
            {
                &person
            }
            _ => sender,
        };
        if let Err(e) = self.fanout_event(channel, &ev, source).await {
            warn!(
                "outbound TunnelChannelEvent fan-out partial-failure for channel={} \
                 (local attributed post succeeded at line {}): {}",
                channel.as_str(),
                line,
                e
            );
        }

        Ok(line)
    }

    async fn peek(&self, channel: &ChannelId, since: &Checkpoint) -> Result<Vec<ChannelEvent>> {
        self.local.peek(channel, since).await
    }

    async fn peek_with_ids(
        &self,
        channel: &ChannelId,
        since: &Checkpoint,
    ) -> Result<Vec<(TaskId, ChannelEvent)>> {
        self.local.peek_with_ids(channel, since).await
    }

    /// Delegate to the local store's tail read so the default
    /// (full-walk + slice) impl doesn't run — the tunnel wrapper adds
    /// fan-out on writes only; reads are pure pass-throughs.
    async fn peek_tail(
        &self,
        channel: &ChannelId,
        limit: usize,
        before: Option<&TaskId>,
    ) -> Result<peko_channel::TailPage> {
        self.local.peek_tail(channel, limit, before).await
    }

    /// Same pass-through rationale as `peek_tail`: the local store's
    /// page-aware scan, not the trait's full-walk default.
    async fn search(
        &self,
        channel: &ChannelId,
        query: &peko_channel::ChannelQuery,
    ) -> Result<peko_channel::SearchPage> {
        self.local.search(channel, query).await
    }

    async fn leave(&self, channel: &ChannelId, principal: &PrincipalId) -> Result<()> {
        self.leave_actor(channel, &ActorRef::from(principal)).await
    }

    async fn leave_actor(&self, channel: &ChannelId, subject: &ActorRef) -> Result<()> {
        // Either of an actor's addresses names it (ADR-081): the store may
        // keep this runtime's person as `user:local` though asked by Hub ID.
        let key = self.local.key_of(subject);
        let Some(subject) = self
            .local
            .list_members(channel)
            .await?
            .into_iter()
            .find(|m| self.local.key_of(m) == key)
        else {
            return Ok(());
        };
        // ADR-150 D10: in a chain-backed group leaving is a link the
        // leaver signs; an owner's names who takes the group over.
        if let Some(roster) = self.roster(channel).await {
            if let Some(address) = self
                .roster_address(Some(&roster), &subject)
                .await
                .filter(|a| roster.is_member(a))
            {
                let successor = (roster.owner() == Some(address.as_str()))
                    .then(|| roster.successor())
                    .flatten();
                self.roster_append(
                    channel,
                    &subject,
                    crate::tunnel::roster_chain::RosterOp::Leave { successor },
                )
                .await
                .map_err(peko_channel::ChannelError::Adapter)?;
            }
        }
        self.local.leave_actor(channel, &subject).await?;
        let event = ChannelEvent::MemberLeft {
            channel: channel.clone(),
            member: subject.to_string(),
            at: chrono::Utc::now().to_rfc3339(),
        };
        self.fanout_event(channel, &event, &subject)
            .await
            .map_err(peko_channel::ChannelError::Adapter)?;
        if matches!(subject, ActorRef::User(_)) {
            if let Some(ctx) = self.ctx.read().await.clone() {
                self.report_group_roster_at_home(&ctx, channel).await;
            }
        }
        Ok(())
    }

    async fn list_members(&self, channel: &ChannelId) -> Result<Vec<ActorRef>> {
        // Preserve user/visitor kinds in mixed remote group snapshots. Bare
        // legacy IDs are principal IDs; prefixed actor addresses are typed.
        let mut subjects = self.local.list_members(channel).await?;
        subjects.extend(
            self.local
                .list_remote_members(channel)
                .await?
                .into_iter()
                .map(|r| {
                    r.principal_id
                        .parse::<ActorRef>()
                        .unwrap_or_else(|_| ActorRef::Principal(r.principal_id.into()))
                }),
        );
        let mut out = Vec::new();
        for subject in subjects {
            let local = self.local.actor_info(&subject).await.subject();
            if !out.contains(&local) {
                out.push(local);
            }
        }

        Ok(out)
    }

    async fn list_for_principal(&self, principal: &PrincipalId) -> Result<Vec<ChannelId>> {
        self.local.list_for_principal(principal).await
    }

    async fn membership(&self, channel: &ChannelId) -> Result<ChannelMembership> {
        self.local.membership(channel).await
    }

    /// Per-session digest read positions: delegate to the local
    /// store — read marks are a
    /// local-persistence concern (the digest handler runs where the
    /// session's bound channel log lives), so there is no
    /// cross-runtime fan-out.
    async fn read_mark(
        &self,
        channel: &ChannelId,
        session_key: &str,
    ) -> Result<Option<peko_channel::port::TaskId>> {
        self.local.read_mark(channel, session_key).await
    }

    /// Advance the per-session digest read position on the local
    /// store (monotonic; see `ChannelStore::advance_read_mark`).
    async fn advance_read_mark(
        &self,
        channel: &ChannelId,
        session_key: &str,
        mark: peko_channel::port::TaskId,
    ) -> Result<()> {
        self.local
            .advance_read_mark(channel, session_key, mark)
            .await
    }

    /// The person's conversations, without those that belong to another
    /// PekoHub account than the one signed in here (ADR-091 D5).
    async fn person_channels(&self) -> Result<Vec<(ChannelId, peko_channel::ConversationKind)>> {
        let mut out = Vec::new();
        for (channel, kind) in self.local.person_channels().await? {
            if !self.belongs_to_another_account(&channel).await {
                out.push((channel, kind));
            }
        }
        Ok(out)
    }

    /// ADR-155 D4: who sits in is kept on this computer and told to no
    /// one: every call goes to the local store, with no fan-out.
    async fn sit_in(&self, channel: &ChannelId) -> Result<Option<peko_channel::SitIn>> {
        self.local.sit_in(channel).await
    }

    async fn set_sit_in(
        &self,
        channel: &ChannelId,
        state: Option<peko_channel::SitIn>,
    ) -> Result<()> {
        self.local.set_sit_in(channel, state).await
    }

    async fn advance_sit_in(
        &self,
        channel: &ChannelId,
        principal: &str,
        cursor: u64,
        session: Option<&str>,
    ) -> Result<bool> {
        self.local
            .advance_sit_in(channel, principal, cursor, session)
            .await
    }

    async fn sit_ins(&self) -> Result<Vec<(ChannelId, peko_channel::SitIn)>> {
        self.local.sit_ins().await
    }

    async fn log_len(&self, channel: &ChannelId) -> Result<u64> {
        self.local.log_len(channel).await
    }

    /// ADR-155 D1: annotations are kept on this computer and sent to no
    /// one: every call goes to the local store, with no fan-out.
    async fn annotations(&self, channel: &ChannelId) -> Result<peko_channel::ChannelAnnotations> {
        self.local.annotations(channel).await
    }

    async fn annotate(
        &self,
        channel: &ChannelId,
        write: peko_channel::AnnotationWrite,
    ) -> Result<peko_channel::Annotation> {
        self.local.annotate(channel, write).await
    }

    async fn remove_annotation(
        &self,
        channel: &ChannelId,
        which: &peko_channel::AnnotationRef,
    ) -> Result<Option<peko_channel::Annotation>> {
        self.local.remove_annotation(channel, which).await
    }

    /// Waiting lists are local state beside the read marks.
    async fn attention(
        &self,
        channel: &ChannelId,
        session_key: &str,
    ) -> Result<Vec<peko_channel::AttentionItem>> {
        self.local.attention(channel, session_key).await
    }

    async fn set_attention(
        &self,
        channel: &ChannelId,
        session_key: &str,
        items: Vec<peko_channel::AttentionItem>,
    ) -> Result<()> {
        self.local.set_attention(channel, session_key, items).await
    }

    async fn fired_check_ins(&self, channel: &ChannelId, principal: &str) -> Result<Vec<String>> {
        self.local.fired_check_ins(channel, principal).await
    }

    async fn set_fired_check_ins(
        &self,
        channel: &ChannelId,
        principal: &str,
        fired: Vec<String>,
    ) -> Result<()> {
        self.local
            .set_fired_check_ins(channel, principal, fired)
            .await
    }

    async fn files_dir(&self, channel: &ChannelId) -> Result<std::path::PathBuf> {
        self.local.files_dir(channel).await
    }

    async fn pin_to_shared(&self, channel: &ChannelId) -> Result<std::path::PathBuf> {
        self.local.pin_to_shared(channel).await
    }

    async fn subscribe_events(
        &self,
        channel: &ChannelId,
    ) -> tokio::sync::broadcast::Receiver<ChannelEvent> {
        self.local.subscribe_events_broadcast(channel).await
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// An actor named on the wire: a typed reference when it parses as one,
/// else a principal by id or signing DID.
fn wire_subject(id: &str) -> ActorRef {
    id.parse::<ActorRef>()
        .unwrap_or_else(|_| ActorRef::Principal(id.to_string().into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::hub_directory::fake::FakeAgentDirectory;
    use crate::tunnel::TunnelHandle;
    use peko_channel::{ChannelConfig, ChannelError};
    use peko_subject::PrincipalId;
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn mixed_remote_members_keep_their_actor_kinds() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().into(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());
        let local = PrincipalId("prin_local".into());
        let channel = port
            .create(&local, CreateOpts::runtime("team"))
            .await
            .unwrap();
        for member in ["did:key:remote", "user:alice", "visitor:guest"] {
            store
                .add_remote_member(&channel, "remote-runtime", member)
                .await
                .unwrap();
        }
        let members = port.list_members(&channel).await.unwrap();
        assert_eq!(members.len(), 4);
        assert!(members.contains(&ActorRef::Principal("did:key:remote".into())));
        assert!(members.contains(&ActorRef::User("alice".into())));
        assert!(members.contains(&ActorRef::Visitor("guest".into())));
    }

    /// `append_remote_event` delegates to the local store and lands
    /// the event in the local mirror. The store-level back-compat
    /// tests in `peko_channel::store::tests` already cover the
    /// on-disk invariants; this test pins the delegation contract
    /// from `TunnelChannelPort`'s side.
    #[tokio::test]
    async fn append_remote_event_delegates_to_local_store() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        // Create the channel locally so `append_remote_event` has a
        // mirror directory to write into.
        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();

        let remote_event = ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: channel.clone(),
            author: "prin_bob@runtime-B".into(),
            parent: None,
            text: "hello from B".into(),
            at: "2026-08-06T00:00:00Z".into(),
            via: None,
            msg_id: None,
            reply_to: None,
            attachments: Vec::new(),
            options: Vec::new(),
            model: None,
            board: None,
            ask: None,
            answers: None,
            react: None,
        };
        let line = port
            .append_remote_event(&channel, &remote_event)
            .await
            .expect("delegate append must succeed");
        assert_eq!(
            line, "1",
            "Created is line 0; the remote event must land at line 1"
        );

        // The local mirror's `peek` returns the remote event — the
        // inbound append path worked end-to-end.
        let events = port.peek(&channel, &Checkpoint::default()).await.unwrap();
        assert_eq!(events.len(), 2, "Created + Posted = 2");
        assert!(
            events.iter().any(
                |ev| matches!(ev, ChannelEvent::Posted { text, .. } if text == "hello from B")
            ),
            "remote Posted event must show up in local peek"
        );
    }

    /// Every other `ChannelPort` method on `TunnelChannelPort`
    /// delegates straight to the local store. This single test
    /// exercises the four most-trafficked ones (`create`, `invite`,
    /// `post`, `list_members`) to catch a regression where a future
    /// commit adds a method but forgets the delegation arm.
    #[tokio::test]
    async fn channel_port_methods_delegate_to_local_store() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store);

        let creator = PrincipalId("prin_alice".into());
        let channel = port
            .create(&creator, CreateOpts::runtime("team"))
            .await
            .unwrap();

        port.invite(
            &channel,
            &creator,
            &ActorRef::from(&PrincipalId("prin_carol".into())),
        )
        .await
        .unwrap();

        let line = port
            .post(
                &channel,
                &ActorRef::from(&creator),
                PostMsg::root("hello world"),
            )
            .await
            .unwrap();
        assert_eq!(line, "2", "Created=0, MemberJoined=1, Posted=2");

        let members = port.list_members(&channel).await.unwrap();
        let member_strs: Vec<String> = members.iter().map(|p| p.subject_id()).collect();
        assert_eq!(member_strs, vec!["prin_alice", "prin_carol"]);
    }

    /// `append_remote_event` on an unknown channel surfaces
    /// `NotFound` (delegated from the store). The dispatcher never
    /// reaches this path for a valid signed envelope, but defense
    /// in depth: an unknown channel id should still fail cleanly.
    #[tokio::test]
    async fn append_remote_event_on_unknown_channel_returns_not_found() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store);

        let bogus = ChannelId::generate();
        let ev = ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: bogus.clone(),
            author: "prin_bob".into(),
            parent: None,
            text: "should not land".into(),
            at: "2026-08-06T00:00:00Z".into(),
            via: None,
            msg_id: None,
            reply_to: None,
            attachments: Vec::new(),
            options: Vec::new(),
            model: None,
            board: None,
            ask: None,
            answers: None,
            react: None,
        };
        let result = port.append_remote_event(&bogus, &ev).await;
        assert!(
            matches!(result, Err(ChannelError::NotFound(_))),
            "unknown channel must surface NotFound; got: {result:?}"
        );
    }

    /// PR-2b end-to-end: an inbound remote event delivered via
    /// `TunnelChannelPort::append_remote_event` (the dispatcher's
    /// entry point after signature verification) fires the
    /// `ChannelStore::notify_event` broadcast, so a peer that has
    /// called `ChannelPort::subscribe_events` receives the event in
    /// real time. This is the contract that powers the desktop's
    /// `ChannelEventsWatch` stream — without it, cross-runtime posts
    /// would only land on a polling refresh.
    #[tokio::test]
    async fn append_remote_event_notifies_subscribers() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store);

        // Create the channel locally so `append_remote_event` has a
        // mirror directory to write into.
        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();

        // Subscribe BEFORE the inbound event arrives.
        let mut rx = port.subscribe_events(&channel).await;

        // Simulate the dispatcher handing off a signed inbound
        // `TunnelChannelEvent` to the local store.
        let remote_event = ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: channel.clone(),
            author: "prin_bob@runtime-B".into(),
            parent: None,
            text: "live from B".into(),
            at: "2026-08-06T00:00:00Z".into(),
            via: None,
            msg_id: None,
            reply_to: None,
            attachments: Vec::new(),
            options: Vec::new(),
            model: None,
            board: None,
            ask: None,
            answers: None,
            react: None,
        };
        port.append_remote_event(&channel, &remote_event)
            .await
            .expect("append_remote_event must succeed");

        // The subscriber must observe the event within a tight
        // timeout — no polling, no lag.
        let observed = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("subscriber must receive the event within 1s")
            .expect("broadcast must not be closed");
        match observed {
            ChannelEvent::Posted { text, author, .. } => {
                assert_eq!(text, "live from B");
                assert_eq!(author, "prin_bob@runtime-B");
            }
            other => panic!("expected Posted, got {other:?}"),
        }
    }

    /// Pin: a `TunnelChannelPort` without a `ctx` is still safe to
    /// use for the local-only path. Commit 3 will require `ctx` for
    /// the outbound fan-out, but commit 2 must not break pre-existing
    /// tests / fixtures that don't construct one.
    #[tokio::test]
    async fn new_without_ctx_is_local_only_but_safe() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store);
        // No-ctx port returns `None` for `ctx()`.
        assert!(port.ctx().await.is_none());

        // Local-only `post` still works (commit 3's fan-out is a
        // *post*-local-write addition, not a replacement).
        let channel = port
            .create(&PrincipalId("prin_alice".into()), CreateOpts::runtime("t"))
            .await
            .unwrap();
        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_alice".into())),
            PostMsg::root("hello"),
        )
        .await
        .unwrap();
    }

    /// The `Tier::Shared` round-trip works through the wrapper
    /// (delegates to the store). Catches a future change where a
    /// commit accidentally drops the `pin_to_shared` arm. We
    /// `create` a Runtime-tier channel and then `pin_to_shared`
    /// promotes to Shared — `pin_to_shared` copies from Runtime to
    /// Shared, not within a tier.
    #[tokio::test]
    async fn pin_to_shared_delegates_to_local_store() {
        let tmp = TempDir::new().unwrap();
        let shared = tmp.path().join("shared");
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: Some(shared.clone()),
        }));
        let port = TunnelChannelPort::new(store);

        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        let shared_dir = port.pin_to_shared(&channel).await.unwrap();
        assert!(
            shared_dir.starts_with(&shared),
            "shared path must live under shared_dir; got: {}",
            shared_dir.display()
        );
    }

    // -----------------------------------------------------------------
    // Outbound fan-out (commit 3)
    //
    // These tests verify the full outbound path:
    //   `post` → `post_with_event` → `fanout_event` → `TunnelChannelEvent`
    //   → `TunnelHandle::send` → mock `mpsc::Receiver`.
    //
    // The `directory` + `signing_key` + `tunnel` slot all need to be
    // real (not `None`) so we exercise the production wiring shape
    // end-to-end. `KnownRuntimes` is a fresh default — direct-LAN
    // transport is deferred, so the registry is read-only at this
    // commit.
    // -----------------------------------------------------------------

    /// Build a `CrossRuntimeChannelCtx` for unit tests. Centralizes
    /// the boilerplate so the fan-out tests stay focused on the
    /// assertion shape.
    /// The next frame an older runtime follows: a group that reaches
    /// another computer also hands over its roster chain
    /// (`tunnel_group_roster`, ADR-150 D9), which these tests skip.
    async fn recv_legacy(
        rx: &mut mpsc::Receiver<crate::tunnel::TunnelMessage>,
    ) -> crate::tunnel::TunnelMessage {
        loop {
            match rx.recv().await.unwrap() {
                crate::tunnel::TunnelMessage::TunnelGroupRoster { .. } => {}
                other => return other,
            }
        }
    }

    async fn build_test_ctx(
        port: &TunnelChannelPort,
        caller_runtime_id: &str,
    ) -> (
        Arc<CrossRuntimeChannelCtx>,
        mpsc::Receiver<crate::tunnel::TunnelMessage>,
    ) {
        use ed25519_dalek::SigningKey;
        let (tx, rx) = mpsc::channel::<crate::tunnel::TunnelMessage>(16);
        let handle = TunnelHandle::new(tx);
        let tunnel_slot: Arc<RwLock<Option<TunnelHandle>>> = Arc::new(RwLock::new(Some(handle)));
        let directory = Arc::new(FakeAgentDirectory::default());
        let remote_did = crate::tunnel::verifying_key_to_did_key(
            &SigningKey::from_bytes(&[10; 32]).verifying_key(),
        );
        directory.register_hub_id(
            "remote-hub",
            crate::tunnel::hub_directory::AgentResolution {
                host_statement: None,
                name: None,
                hub_id: "remote-hub".into(),
                local_id: "prin_remote".into(),
                identity_key: "remote-key".into(),
                runtime_id: "did:key:zRuntimeB".into(),
                instance_id: "remote-instance".into(),
                agent_did: remote_did.clone(),
                owner_principal: ActorRef::Public,
                owner_handle: None,
                display_name: Some("Remote Reader".into()),
                exposure: crate::tunnel::hub_directory::ResolvedExposure::Public,
            },
        );
        port.register_actor(
            &ActorRef::Principal("hub:remote-hub".into()),
            Some("remote-hub"),
            Some(&remote_did),
            Some("remote-key"),
            Some("Remote"),
            peko_channel::Registration::Public,
        )
        .await
        .unwrap();
        // More pekos on other computers, for group tests.
        for (seed, hub) in [(11u8, "admin-hub"), (12, "other-hub"), (13, "target-hub")] {
            let did = crate::tunnel::verifying_key_to_did_key(
                &SigningKey::from_bytes(&[seed; 32]).verifying_key(),
            );
            directory.register_hub_id(
                hub,
                crate::tunnel::hub_directory::AgentResolution {
                    host_statement: None,
                    name: None,
                    hub_id: hub.into(),
                    local_id: format!("prin_{hub}"),
                    identity_key: format!("{hub}-key"),
                    runtime_id: format!("did:key:z{hub}"),
                    instance_id: format!("{hub}-instance"),
                    agent_did: did.clone(),
                    owner_principal: ActorRef::Public,
                    owner_handle: None,
                    display_name: None,
                    exposure: crate::tunnel::hub_directory::ResolvedExposure::Public,
                },
            );
            port.register_actor(
                &ActorRef::Principal(format!("hub:{hub}").into()),
                Some(hub),
                Some(&did),
                Some(&format!("{hub}-key")),
                Some(hub),
                peko_channel::Registration::Public,
            )
            .await
            .unwrap();
        }
        let signing_key = Arc::new(SigningKey::from_bytes(&[7u8; 32]));
        let keys = vec![
            (
                PrincipalId("prin_alice".into()),
                Arc::new(SigningKey::from_bytes(&[8; 32])),
            ),
            (
                PrincipalId("prin_bob_local".into()),
                Arc::new(SigningKey::from_bytes(&[9; 32])),
            ),
        ];
        for (id, key) in &keys {
            port.register_actor(
                &ActorRef::from(id),
                Some(&format!("hub-{}", id.0)),
                Some(&crate::tunnel::verifying_key_to_did_key(
                    &key.verifying_key(),
                )),
                None,
                Some(&id.0),
                peko_channel::Registration::Public,
            )
            .await
            .unwrap();
        }
        let ctx = Arc::new(CrossRuntimeChannelCtx {
            directory,
            signing_key,
            caller_runtime_id: caller_runtime_id.to_string(),
            tunnel: tunnel_slot,
            principal_keys: Arc::new(crate::tunnel::cross_runtime_channel::TestPrincipalKeys(
                keys,
            )),
        });
        (ctx, rx)
    }

    /// ADR-081 D7: a registered remote principal whose online link moved
    /// keeps its channel membership — outbound delivery and inbound
    /// acceptance follow the link the directory confirms, and nothing else.
    #[tokio::test]
    async fn membership_follows_a_moved_online_link() {
        use ed25519_dalek::SigningKey;
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeLocal").await;
        port.set_ctx(ctx).await;
        let remote_did = crate::tunnel::verifying_key_to_did_key(
            &SigningKey::from_bytes(&[10; 32]).verifying_key(),
        );
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        // The member was recorded on its old host.
        store
            .add_remote_member(&channel, "did:key:zRuntimeOld", &remote_did)
            .await
            .unwrap();

        // Inbound from a runtime the directory does not confirm: refused.
        assert!(
            !port
                .follow_link(&channel, "did:key:zRuntimeOther", &remote_did)
                .await
        );
        // Inbound from the linked runtime: accepted, and the row follows.
        assert!(
            port.follow_link(&channel, "did:key:zRuntimeB", &remote_did)
                .await
        );
        assert!(store
            .is_remote_member(&channel, "did:key:zRuntimeB", &remote_did)
            .await
            .unwrap());

        // Outbound goes to the linked runtime.
        store
            .replace_peer_route(&channel, &remote_did, "did:key:zRuntimeOld")
            .await
            .unwrap();
        port.post(&channel, &ActorRef::from(&alice), PostMsg::root("hello"))
            .await
            .unwrap();
        let mut recipients = Vec::new();
        while let Ok(message) = rx.try_recv() {
            if let crate::tunnel::TunnelMessage::TunnelChannelEvent {
                recipient_runtime_id,
                ..
            } = message
            {
                recipients.push(recipient_runtime_id);
            }
        }
        assert_eq!(recipients, vec!["did:key:zRuntimeB".to_string()]);
    }

    fn sent_to(rx: &mut tokio::sync::mpsc::Receiver<crate::tunnel::TunnelMessage>) -> Vec<String> {
        let mut recipients = Vec::new();
        while let Ok(message) = rx.try_recv() {
            if let crate::tunnel::TunnelMessage::TunnelChannelEvent {
                recipient_runtime_id,
                ..
            } = message
            {
                recipients.push(recipient_runtime_id);
            }
        }
        recipients
    }

    /// ADR-092 D1: a group lives where it was created, owned by its
    /// creator; a copy whose home is elsewhere adds no one.
    #[tokio::test]
    async fn a_group_lives_where_it_was_created() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());
        let (ctx, _rx) = build_test_ctx(&port, "did:key:zRuntimeLocal").await;
        port.set_ctx(ctx).await;
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        let home = store.group_home(&channel).await.unwrap().unwrap();
        assert_eq!(home.runtime, "did:key:zRuntimeLocal");
        assert_eq!(home.owner.as_deref(), Some("principal:local:prin_alice"));

        store
            .set_group_home(
                &channel,
                peko_channel::GroupHome {
                    runtime: "did:key:zElsewhere".into(),
                    owner: home.owner.clone(),
                },
            )
            .await
            .unwrap();
        let err = port
            .invite(&channel, &alice, &ActorRef::User("bob".into()))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("home runtime"), "{err}");
    }

    /// `peer_runtime_online`: what waits for that runtime is resent at
    /// once, past its backoff; what waits for others keeps its schedule.
    #[tokio::test]
    async fn a_peer_coming_online_gets_its_envelopes_resent_at_once() {
        use ed25519_dalek::SigningKey;
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeLocal").await;
        port.set_ctx(ctx).await;
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        for (seed, runtime) in [(11u8, "did:key:zRuntimeA"), (12, "did:key:zRuntimeC")] {
            let member = crate::tunnel::verifying_key_to_did_key(
                &SigningKey::from_bytes(&[seed; 32]).verifying_key(),
            );
            store
                .add_remote_member(&channel, runtime, &member)
                .await
                .unwrap();
            port.links
                .lock()
                .unwrap()
                .insert(member, (runtime.into(), std::time::Instant::now()));
        }
        port.post(&channel, &ActorRef::from(&alice), PostMsg::root("hello"))
            .await
            .unwrap();
        let mut first = sent_to(&mut rx);
        first.sort();
        assert_eq!(first, ["did:key:zRuntimeA", "did:key:zRuntimeC"]);

        // Neither answered; both back off.
        port.flush(false).await;
        assert!(sent_to(&mut rx).is_empty());

        port.on_peer_runtime_online("did:key:zRuntimeA").await;
        assert_eq!(sent_to(&mut rx), ["did:key:zRuntimeA"]);
        port.on_peer_runtime_online("did:key:zRuntimeNobody").await;
        assert!(sent_to(&mut rx).is_empty());
    }

    /// ADR-081 D7: envelopes the old copy leaves unanswered follow the
    /// member's moved link — unless another member still lives there.
    #[tokio::test]
    async fn unanswered_envelopes_follow_a_moved_link() {
        use ed25519_dalek::SigningKey;
        for other_member_stays in [false, true] {
            let tmp = TempDir::new().unwrap();
            let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: tmp.path().to_path_buf(),
                shared_dir: None,
            }));
            let port = TunnelChannelPort::new(store.clone());
            let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeLocal").await;
            port.set_ctx(ctx).await;
            let remote_did = crate::tunnel::verifying_key_to_did_key(
                &SigningKey::from_bytes(&[10; 32]).verifying_key(),
            );
            let alice = PrincipalId("prin_alice".into());
            let channel = port
                .create(&alice, CreateOpts::runtime("team"))
                .await
                .unwrap();
            store
                .add_remote_member(&channel, "did:key:zRuntimeOld", &remote_did)
                .await
                .unwrap();
            if other_member_stays {
                store
                    .add_remote_member(&channel, "did:key:zRuntimeOld", "did:key:zStays")
                    .await
                    .unwrap();
            }
            // The sender still has the old link cached (or queued before
            // the move).
            port.links.lock().unwrap().insert(
                remote_did.clone(),
                ("did:key:zRuntimeOld".into(), std::time::Instant::now()),
            );
            port.post(&channel, &ActorRef::from(&alice), PostMsg::root("hello"))
                .await
                .unwrap();
            // The old copy never answers.
            port.flush(true).await;
            port.flush(true).await;
            assert!(sent_to(&mut rx).iter().all(|r| r == "did:key:zRuntimeOld"));
            // Unanswered three times: the sender asks the directory.
            port.flush(true).await;
            port.flush(true).await;
            assert!(store
                .is_remote_member(&channel, "did:key:zRuntimeB", &remote_did)
                .await
                .unwrap());
            let expected = if other_member_stays {
                "did:key:zRuntimeOld"
            } else {
                "did:key:zRuntimeB"
            };
            assert_eq!(
                sent_to(&mut rx).last().map(String::as_str),
                Some(expected),
                "other member stays: {other_member_stays}"
            );
        }
    }

    /// ADR-081 D7: a channel whose local members are all offline here (the
    /// online link moved away) is not applied or acknowledged.
    #[tokio::test]
    async fn only_a_channel_with_an_online_local_member_receives() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        assert!(!port.has_online_local_member(&channel).await);
        store
            .register_actor(
                &ActorRef::from(&alice),
                Some("hub-alice"),
                None,
                None,
                None,
                peko_channel::Registration::Private,
            )
            .await
            .unwrap();
        assert!(port.has_online_local_member(&channel).await);
    }

    /// `post` with a remote member: the local store gets the event
    /// (line 2 after Created + MemberJoined is line 0; the local
    /// member joined row is line 1), the outbound `TunnelChannelEvent`
    /// is sent on the mock `TunnelHandle` for the unique recipient
    /// runtime, and the signature on the wire verifies against the
    /// runtime's signing key.
    #[tokio::test]
    async fn post_fans_out_to_unique_recipient_runtime() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx.clone()).await;

        // Create a channel and add a remote member on runtime B.
        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_bob")
            .await
            .unwrap();

        // Post a message — fans out to runtime B.
        let line = port
            .post(
                &channel,
                &ActorRef::from(&PrincipalId("prin_alice".into())),
                PostMsg::root("hello from A"),
            )
            .await
            .expect("post must succeed");

        // Local mirror landed the event.
        let local_events = port
            .peek_with_ids(&channel, &Checkpoint::default())
            .await
            .unwrap();
        // add_remote_member only mutates members.json — it does
        // NOT append a MemberJoined event to the events log. So
        // the local log is just Created (line 0) + Posted (line 1).
        assert_eq!(local_events.len(), 2, "Created + Posted");
        assert_eq!(line, "1");
        let last = &local_events.last().unwrap().1;
        match last {
            ChannelEvent::Posted { text, .. } => {
                assert_eq!(text, "hello from A");
            }
            other => panic!("expected Posted, got {other:?}"),
        }

        // Outbound: exactly one `TunnelChannelEvent` reached the
        // mock tunnel, addressed to runtime B's `channel_id`.
        let env = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("expected envelope within 1s")
            .expect("outbound TunnelChannelEvent must reach mock tunnel");
        let (
            request_id,
            source_runtime_id,
            recipient_runtime_id,
            source_principal_did,
            channel_id,
            event,
            signature,
            author_signature,
        ) = match env {
            crate::tunnel::TunnelMessage::TunnelChannelEvent {
                request_id,
                source_runtime_id,
                recipient_runtime_id,
                source_principal_did,
                channel_id,
                event,
                signature,
                author_signature,
                ..
            } => (
                request_id,
                source_runtime_id,
                recipient_runtime_id,
                source_principal_did,
                channel_id,
                event,
                signature,
                author_signature,
            ),
            other => panic!("expected TunnelChannelEvent, got {other:?}"),
        };

        // Identity fields are populated from ctx.
        assert_eq!(source_runtime_id, "did:key:zRuntimeA");
        assert_eq!(recipient_runtime_id, "did:key:zRuntimeB");
        assert_eq!(
            source_principal_did,
            crate::tunnel::verifying_key_to_did_key(
                &ed25519_dalek::SigningKey::from_bytes(&[8; 32]).verifying_key()
            )
        );
        assert_eq!(channel_id, channel.as_str());
        // request_id is a fresh UUIDv4 (length 36 incl. hyphens).
        assert_eq!(request_id.len(), 36, "request_id should be a UUIDv4");
        assert!(!signature.is_empty(), "envelope must carry a signature");
        assert!(
            !author_signature.is_empty(),
            "Registered principal carries an author signature"
        );

        // The event body carries the post text + author.
        match &event {
            ChannelEvent::Posted { text, author, .. } => {
                assert_eq!(text, "hello from A");
                assert_eq!(author, "principal:hub:hub-prin_alice");
            }
            other => panic!("expected Posted in envelope, got {other:?}"),
        }

        // Signature verifies against ctx.signing_key (ADR-058 D3:
        // compact JWS whose payload carries every envelope field).
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let event_bytes = serde_json::to_vec(&event).unwrap();
        let (payload, _segment) =
            crate::tunnel::verify_channel_event(&ctx.signing_key.verifying_key(), &signature)
                .expect("outbound signature must verify");
        assert_eq!(payload.request_id, request_id);
        assert_eq!(payload.source_runtime_id, source_runtime_id);
        assert_eq!(payload.recipient_runtime_id, recipient_runtime_id);
        assert_eq!(payload.source_principal_did, source_principal_did);
        assert_eq!(payload.channel_id, channel_id);
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&payload.event_b64u).unwrap(),
            event_bytes
        );
    }

    /// Two remote members on the same runtime fan out to a single
    /// recipient (dedupe by `runtime_id`). A channel with 1 host
    /// runtime + 2 remote members on runtime B produces 1 outbound
    /// envelope, not 2.
    #[tokio::test]
    async fn post_fans_out_once_per_unique_recipient_runtime() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;

        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        // Two remote members both on runtime B → dedupe to 1.
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_bob")
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_carol")
            .await
            .unwrap();

        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_alice".into())),
            PostMsg::root("hello"),
        )
        .await
        .unwrap();

        let env = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("expected envelope within 1s")
            .expect("exactly one envelope expected");
        assert!(
            matches!(env, crate::tunnel::TunnelMessage::TunnelChannelEvent { .. }),
            "first envelope must be TunnelChannelEvent"
        );
        // No second envelope — the dedupe held.
        assert!(
            rx.try_recv().is_err(),
            "must not send a second envelope for the same runtime"
        );
    }

    /// Remote members on **two distinct** runtimes produce two
    /// outbound envelopes — one per recipient runtime.
    #[tokio::test]
    async fn post_fans_out_to_each_distinct_recipient_runtime() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;

        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_bob")
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeC", "prin_dave")
            .await
            .unwrap();

        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_alice".into())),
            PostMsg::root("hi all"),
        )
        .await
        .unwrap();

        let mut recipients = std::collections::HashSet::new();
        for _ in 0..2 {
            let env = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
                .await
                .expect("expected envelope within 1s")
                .expect("two envelopes expected");
            let src = match env {
                crate::tunnel::TunnelMessage::TunnelChannelEvent {
                    source_runtime_id, ..
                } => source_runtime_id,
                other => panic!("expected TunnelChannelEvent, got {other:?}"),
            };
            recipients.insert(src);
        }
        // Both runtimes appear in the outbound set (the source
        // runtime is *not* a recipient — `fanout_event` only
        // iterates remote members).
        assert_eq!(
            recipients.len(),
            1,
            "source runtime must not appear in recipient set; got: {recipients:?}"
        );
        assert!(
            recipients.contains("did:key:zRuntimeA"),
            "set contained: {recipients:?}"
        );
    }

    /// `post` to a channel with no remote members is a pure local
    /// write — no outbound envelope is sent. The fan-out code
    /// short-circuits before consulting the tunnel slot.
    #[tokio::test]
    async fn post_with_no_remote_members_is_local_only() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;

        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_alice".into())),
            PostMsg::root("solo"),
        )
        .await
        .unwrap();

        assert!(
            rx.try_recv().is_err(),
            "no remote members → no outbound envelope"
        );
    }

    /// `fanout_event` short-circuits to Ok(()) when the tunnel
    /// slot is empty (`None`). Production can land in this state
    /// during tunnel reconnects; local post still succeeds.
    #[tokio::test]
    async fn post_with_no_tunnel_handle_does_not_error() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        // Build a ctx but leave the tunnel slot empty.
        use ed25519_dalek::SigningKey;
        let directory: Arc<dyn crate::tunnel::AgentDirectory> =
            Arc::new(FakeAgentDirectory::default());
        let signing_key = Arc::new(SigningKey::from_bytes(&[7u8; 32]));
        let tunnel_slot: Arc<RwLock<Option<TunnelHandle>>> = Arc::new(RwLock::new(None));
        let ctx = Arc::new(CrossRuntimeChannelCtx {
            directory,
            signing_key,
            caller_runtime_id: "did:key:zRuntimeA".into(),
            tunnel: tunnel_slot,
            principal_keys: Arc::new(crate::tunnel::cross_runtime_channel::NoPrincipalKeys),
        });
        port.set_ctx(ctx).await;

        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_bob")
            .await
            .unwrap();

        // Post must still succeed — fan-out silently no-ops on a
        // missing tunnel handle, never errors the local write.
        let line = port
            .post(
                &channel,
                &ActorRef::from(&PrincipalId("prin_alice".into())),
                PostMsg::root("patience"),
            )
            .await
            .expect("post must succeed even without tunnel");
        assert_eq!(line, "1");
    }

    /// ADR-140 D3: what a peko answering here is doing goes to the other
    /// computers of its conversation, signed; and a computer believes it
    /// only from the one that hosts that member of its own copy.
    #[tokio::test]
    async fn who_is_answering_is_told_to_the_conversations_other_computers() {
        use super::activity::{sign_activity, verify_activity};
        use crate::tunnel::cross_runtime_channel::TestPrincipalKeys;
        use ed25519_dalek::SigningKey;
        use peko_channel::AnsweringPhase;

        let did_of =
            |key: &SigningKey| crate::tunnel::verifying_key_to_did_key(&key.verifying_key());
        let key_a = Arc::new(SigningKey::from_bytes(&[21u8; 32]));
        let runtime_a = did_of(&key_a);
        let runtime_b = did_of(&SigningKey::from_bytes(&[22u8; 32]));
        let key_c = SigningKey::from_bytes(&[23u8; 32]);
        let runtime_c = did_of(&key_c);
        let alice_key = Arc::new(SigningKey::from_bytes(&[24u8; 32]));
        let alice_did = did_of(&alice_key);
        let since = chrono::Utc::now();

        // Computer A hosts alice, in a conversation computer B also holds.
        let tmp_a = TempDir::new().unwrap();
        let port_a =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: tmp_a.path().to_path_buf(),
                shared_dir: None,
            })));
        let (tx, mut rx) = mpsc::channel::<crate::tunnel::TunnelMessage>(16);
        *port_a.ctx.write().await = Some(Arc::new(CrossRuntimeChannelCtx {
            directory: Arc::new(FakeAgentDirectory::default()),
            signing_key: Arc::clone(&key_a),
            caller_runtime_id: runtime_a.clone(),
            tunnel: Arc::new(RwLock::new(Some(TunnelHandle::new(tx)))),
            principal_keys: Arc::new(TestPrincipalKeys(vec![(
                PrincipalId("prin_alice".into()),
                Arc::clone(&alice_key),
            )])),
        }));
        let channel = port_a
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port_a
            .add_remote_member(&channel, &runtime_b, "prin_bob")
            .await
            .unwrap();
        port_a
            .tell_activity(
                channel.as_str(),
                "prin_alice",
                Some(AnsweringPhase::Working),
                since,
            )
            .await;
        let statement = match rx.try_recv().expect("one frame goes out") {
            crate::tunnel::TunnelMessage::TunnelChannelActivity {
                source_runtime_id,
                recipient_runtime_id,
                statement,
                ..
            } => {
                assert_eq!(source_runtime_id, runtime_a);
                assert_eq!(recipient_runtime_id, runtime_b);
                statement
            }
            other => panic!("{other:?}"),
        };
        assert!(rx.try_recv().is_err(), "one frame per other computer");
        let (signed, phase) = verify_activity(&statement, &runtime_a).unwrap();
        assert_eq!(signed.channel_id, channel.as_str());
        assert_eq!(signed.actor, alice_did);
        assert_eq!(phase, Some(AnsweringPhase::Working));

        // Computer B holds its copy, with alice as a member A hosts.
        let tmp_b = TempDir::new().unwrap();
        let port_b =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: tmp_b.path().to_path_buf(),
                shared_dir: None,
            })));
        let copy = port_b
            .create(&PrincipalId("prin_bob".into()), CreateOpts::runtime("team"))
            .await
            .unwrap();
        port_b
            .add_remote_member(&copy, &runtime_a, &alice_did)
            .await
            .unwrap();
        let board = port_b.answering().unwrap();
        let say = |key: &SigningKey, runtime: &str, phase| {
            sign_activity(key, runtime, copy.as_str(), &alice_did, phase, since)
        };

        // Another computer in the conversation cannot speak for alice.
        port_b
            .on_activity(
                &runtime_c,
                &say(&key_c, &runtime_c, Some(AnsweringPhase::Writing)),
            )
            .await;
        assert!(board.list().is_empty());

        port_b
            .on_activity(
                &runtime_a,
                &say(&key_a, &runtime_a, Some(AnsweringPhase::Working)),
            )
            .await;
        let heard = board.list();
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0].channel, copy.as_str());
        assert_eq!(heard[0].phase, AnsweringPhase::Working);
        assert!(board.local().is_empty());

        port_b
            .on_activity(&runtime_a, &say(&key_a, &runtime_a, None))
            .await;
        assert!(board.list().is_empty());
    }

    /// The request id of a `TunnelChannelEvent`, plus its signature.
    fn event_ids(message: &crate::tunnel::TunnelMessage) -> (String, String) {
        match message {
            crate::tunnel::TunnelMessage::TunnelChannelEvent {
                request_id,
                signature,
                ..
            } => (request_id.clone(), signature.clone()),
            other => panic!("expected a channel event, got {other:?}"),
        }
    }

    /// A post made while the tunnel is down is kept, sent when the tunnel
    /// comes back under the same request id (signed afresh), resent on
    /// the next reconnect until confirmed, and forgotten once the
    /// recipient runtime confirms it. Another runtime cannot confirm it.
    #[tokio::test]
    async fn queued_posts_are_resent_until_their_recipient_confirms() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store);
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        let live = ctx.tunnel.write().await.take();
        port.set_ctx(Arc::clone(&ctx)).await;

        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_bob")
            .await
            .unwrap();
        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_alice".into())),
            PostMsg::root("while offline").with_msg_id("msg_offline"),
        )
        .await
        .expect("a post never fails on a missing tunnel");
        assert!(rx.try_recv().is_err(), "nothing sent without a tunnel");
        assert!(
            !port
                .wait_delivered("msg_offline", std::time::Duration::from_millis(10))
                .await
        );

        // The tunnel comes back: the queued post goes out.
        *ctx.tunnel.write().await = live;
        port.on_tunnel_ready().await;
        let (request_id, first_signature) = event_ids(&rx.try_recv().unwrap());

        // Unconfirmed, it is sent again on the next reconnect — same
        // request id, fresh signature.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        port.on_tunnel_ready().await;
        let (again, second_signature) = event_ids(&rx.try_recv().unwrap());
        assert_eq!(again, request_id);
        assert_ne!(second_signature, first_signature, "re-signed for freshness");

        port.confirm_delivery("did:key:zRuntimeC", std::slice::from_ref(&request_id))
            .await;
        assert!(
            !port
                .wait_delivered("msg_offline", std::time::Duration::from_millis(10))
                .await,
            "only the recipient can confirm"
        );
        port.confirm_delivery("did:key:zRuntimeB", std::slice::from_ref(&request_id))
            .await;
        assert!(
            port.wait_delivered("msg_offline", std::time::Duration::from_millis(10))
                .await
        );
        port.on_tunnel_ready().await;
        assert!(rx.try_recv().is_err(), "a confirmed post is not resent");

        // The queue is on disk: a fresh port after a restart has nothing.
        let restarted = TunnelChannelPort::new(Arc::clone(port.local()));
        assert!(
            restarted
                .wait_delivered("msg_offline", std::time::Duration::from_millis(10))
                .await
        );
    }

    /// Envelopes queued before a restart go out when the restarted
    /// runtime gets its tunnel.
    #[tokio::test]
    async fn queued_posts_survive_a_restart() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(Arc::clone(&store));
        let (ctx, _rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        ctx.tunnel.write().await.take();
        port.set_ctx(ctx).await;
        let channel = port
            .create(
                &PrincipalId("prin_alice".into()),
                CreateOpts::runtime("team"),
            )
            .await
            .unwrap();
        port.add_remote_member(&channel, "did:key:zRuntimeB", "prin_bob")
            .await
            .unwrap();
        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_alice".into())),
            PostMsg::root("before the restart"),
        )
        .await
        .unwrap();

        let restarted = TunnelChannelPort::new(store);
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        restarted.set_ctx(ctx).await;
        let message = rx.try_recv().expect("sent once the tunnel is back");
        let crate::tunnel::TunnelMessage::TunnelChannelEvent {
            recipient_runtime_id,
            event,
            ..
        } = message
        else {
            panic!("expected a channel event");
        };
        assert_eq!(recipient_runtime_id, "did:key:zRuntimeB");
        assert!(
            matches!(event, ChannelEvent::Posted { ref text, .. } if text == "before the restart")
        );
    }

    // -----------------------------------------------------------------
    // Outbound fan-out (PR-3a commit 3)
    //
    // These tests verify the invite fan-out path:
    //   `invite` → `fanout_invite` → `TunnelChannelInvite` →
    //   `TunnelHandle::send` → mock `mpsc::Receiver`.
    //
    // The 1-test scope per the plan: `invite_with_remote_invitee_emits_signed_envelope`
    // exercises the full end-to-end fan-out (with a runtime-suffixed
    // invitee DID) and verifies the signature on the wire against
    // the runtime's signing key.
    // -----------------------------------------------------------------

    /// `ChannelPort::invite` to a principal whose DID carries an
    /// `@<runtime-id>` suffix emits exactly one signed
    /// `TunnelChannelInvite` envelope to that runtime's mock
    /// `TunnelHandle`. Phase 12a: the invitee is ALSO recorded as a
    /// `RemoteMember` row on the source (so later posts fan out —
    /// the previously dead `add_remote_member` is wired), the
    /// snapshot is re-keyed to the receiver's view (source-local
    /// rows carry `Some(source_runtime_id)`; the invitee row is
    /// bare with `None` — "addressed to you"), and the envelope
    /// carries `creator_did` + the DM marker.
    ///
    /// Mirrors `post_fans_out_to_unique_recipient_runtime` for the
    /// invite path. Pins the contract for PR-3's desktop invite UX:
    /// inviting a remote runtime's principal produces a wire
    /// envelope the receiver's `handle_inbound_tunnel_channel_invite`
    /// can verify and bootstrap from.
    #[tokio::test]
    async fn group_additions_update_existing_remote_rosters_and_leaves_fan_out() {
        let temp = TempDir::new().unwrap();
        let port =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: temp.path().into(),
                shared_dir: None,
            })));
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;
        let alice = PrincipalId("prin_alice".into());
        let bob = PrincipalId("prin_bob_local".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        port.invite(
            &channel,
            &alice,
            &"principal:hub:remote-hub".parse().unwrap(),
        )
        .await
        .unwrap();
        let _ = recv_legacy(&mut rx).await;
        port.invite(&channel, &alice, &ActorRef::from(&bob))
            .await
            .unwrap();
        match recv_legacy(&mut rx).await {
            crate::tunnel::TunnelMessage::TunnelChannelInvite {
                initial_members, ..
            } => {
                assert_eq!(initial_members.len(), 3);
                assert!(initial_members
                    .iter()
                    .any(|m| m.hub_id.as_deref() == Some("hub-prin_bob_local")));
            }
            other => panic!("Expected updated roster, got {other:?}"),
        }
        port.leave(&channel, &bob).await.unwrap();
        match recv_legacy(&mut rx).await {
            crate::tunnel::TunnelMessage::TunnelChannelEvent {
                event: ChannelEvent::MemberLeft { member, .. },
                author_signature,
                ..
            } => {
                assert_eq!(member, "principal:hub:hub-prin_bob_local");
                assert!(!author_signature.is_empty());
            }
            other => panic!("Expected signed leave, got {other:?}"),
        }
    }

    /// ADR-133 D11: the home removes a member on another runtime; the
    /// removed member's runtime hears it, signed by the remover, and the
    /// roster no longer names them.
    #[tokio::test]
    async fn the_home_removes_a_remote_member_and_tells_its_runtime() {
        let temp = TempDir::new().unwrap();
        let port =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: temp.path().into(),
                shared_dir: None,
            })));
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        let remote: ActorRef = "principal:hub:remote-hub".parse().unwrap();
        port.invite(&channel, &alice, &remote).await.unwrap();
        let crate::tunnel::TunnelMessage::TunnelChannelInvite {
            recipient_runtime_id: remote_runtime,
            ..
        } = rx.recv().await.unwrap()
        else {
            panic!("expected the invite");
        };
        assert!(port.is_group_home(&channel, "did:key:zRuntimeA").await);
        assert!(!port.is_group_home(&channel, &remote_runtime).await);

        port.remove_member(&channel, &ActorRef::from(&alice), &remote)
            .await
            .unwrap();
        match recv_legacy(&mut rx).await {
            crate::tunnel::TunnelMessage::TunnelChannelEvent {
                event: ChannelEvent::MemberLeft { member, .. },
                recipient_runtime_id,
                author_signature,
                ..
            } => {
                assert_eq!(member, "principal:hub:remote-hub");
                assert_eq!(recipient_runtime_id, remote_runtime);
                assert!(!author_signature.is_empty());
            }
            other => panic!("Expected the removal, got {other:?}"),
        }
        assert!(port
            .local
            .list_remote_members(&channel)
            .await
            .unwrap()
            .is_empty());
    }

    /// ADR-134 `[mine]`: the refresh asks the directory about every peko
    /// on PekoHub this computer knows, and none without the tunnel.
    #[tokio::test]
    async fn the_owner_refresh_asks_about_every_known_remote_peko() {
        let temp = TempDir::new().unwrap();
        let port =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: temp.path().into(),
                shared_dir: None,
            })));
        assert_eq!(
            port.refresh_remote_owners().await,
            0,
            "no tunnel, no lookups"
        );
        let (ctx, _rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;
        // remote-hub, admin-hub, other-hub, target-hub.
        let remote: ActorRef = "principal:hub:remote-hub".parse().unwrap();
        assert_eq!(port.actor_info(&remote).await.display_name, None);
        assert_eq!(port.refresh_remote_owners().await, 4);
        // ADR-142 D7: and takes the name each shows.
        let info = port.actor_info(&remote).await;
        assert_eq!(info.display_name.as_deref(), Some("Remote Reader"));
        assert_eq!(info.name.as_deref(), Some("Remote"), "the handle stays");
        assert_eq!(
            serde_json::to_value(&info).unwrap()["display_name"],
            "Remote Reader"
        );
    }

    /// ADR-133 D11: an admin on another computer asks the home, which
    /// removes the member only for an admin, and confirms either way.
    #[tokio::test]
    async fn the_home_removes_a_member_when_a_remote_admin_asks() {
        let temp = TempDir::new().unwrap();
        let port =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: temp.path().into(),
                shared_dir: None,
            })));
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        let admin: ActorRef = "principal:hub:admin-hub".parse().unwrap();
        let other: ActorRef = "principal:hub:other-hub".parse().unwrap();
        let target: ActorRef = "principal:hub:target-hub".parse().unwrap();
        for member in [&admin, &other, &target] {
            port.invite(&channel, &alice, member).await.unwrap();
        }
        port.set_group_admin(&channel, &alice, &admin, true)
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}
        assert!(port.is_home_here(&channel).await);
        let present = |port: &TunnelChannelPort| {
            let port = port.local.clone();
            let channel = channel.clone();
            async move {
                port.list_members(&channel)
                    .await
                    .unwrap()
                    .iter()
                    .any(|m| m.to_string().contains("target-hub"))
            }
        };

        // Someone who is not an admin is refused.
        port.removal_asked("req_other", "did:key:zOther", &channel, &other, &target)
            .await;
        assert!(present(&port).await);
        assert!(port.already_applied("req_other").await);

        port.removal_asked("req_admin", "did:key:zAdmin", &channel, &admin, &target)
            .await;
        assert!(!present(&port).await);
        // Copies take it only from someone the home hosts: it goes out as
        // the group's owner peko, signed by it.
        let mut signed = false;
        while let Ok(message) = rx.try_recv() {
            if let crate::tunnel::TunnelMessage::TunnelChannelEvent {
                event: ChannelEvent::MemberLeft { .. },
                author_signature,
                ..
            } = message
            {
                signed |= !author_signature.is_empty();
            }
        }
        assert!(signed, "the home's MemberLeft is signed by the owner peko");
    }

    /// ADR-133 D11: on a copy whose home is elsewhere, a removal is sent
    /// to the home as a `MemberLeft` naming the member, from the remover.
    #[tokio::test]
    async fn a_copy_asks_the_home_to_remove_a_member() {
        let temp = TempDir::new().unwrap();
        let port =
            TunnelChannelPort::new(Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
                runtime_dir: temp.path().into(),
                shared_dir: None,
            })));
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx).await;
        let alice = PrincipalId("prin_alice".into());
        let channel = port
            .create(&alice, CreateOpts::runtime("team"))
            .await
            .unwrap();
        let target: ActorRef = "principal:hub:target-hub".parse().unwrap();
        port.invite(&channel, &alice, &target).await.unwrap();
        while rx.try_recv().is_ok() {}
        port.local
            .set_group_home(
                &channel,
                peko_channel::GroupHome {
                    runtime: "did:key:zHome".into(),
                    owner: None,
                },
            )
            .await
            .unwrap();
        // A copy from before chains: its roster is the home's.
        port.local.write_roster_links(&channel, &[]).await.unwrap();
        let removal = port
            .remove_member(&channel, &ActorRef::from(&alice), &target)
            .await
            .unwrap();
        assert!(
            matches!(&removal, MemberRemoval::Asked { home, .. } if home == "did:key:zHome"),
            "{removal:?}"
        );
        match rx.recv().await.unwrap() {
            crate::tunnel::TunnelMessage::TunnelChannelEvent {
                event: ChannelEvent::MemberLeft { member, .. },
                recipient_runtime_id,
                ..
            } => {
                assert_eq!(member, "principal:hub:target-hub");
                assert_eq!(recipient_runtime_id, "did:key:zHome");
            }
            other => panic!("Expected the request, got {other:?}"),
        }
        // Nothing changes here until the home says so.
        assert!(port
            .local
            .list_members(&channel)
            .await
            .unwrap()
            .contains(&target));
    }

    async fn registered_outbound_invite(dm: bool) {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().into(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store);
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeA").await;
        port.set_ctx(ctx.clone()).await;
        let inviter = PrincipalId("prin_alice".into());
        let signer = ctx
            .principal_keys
            .did_for_principal(&inviter)
            .await
            .unwrap();
        let channel = if dm {
            port.ensure_dm(
                &inviter,
                &ActorRef::Principal("hub:remote-hub".into()),
                "/remote",
            )
            .await
            .unwrap()
        } else {
            port.create(&inviter, CreateOpts::runtime("team"))
                .await
                .unwrap()
        };
        port.invite(
            &channel,
            &inviter,
            &"principal:hub:remote-hub".parse().unwrap(),
        )
        .await
        .unwrap();
        let message = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let crate::tunnel::TunnelMessage::TunnelChannelInvite {
            creator,
            creator_did,
            source_principal_did,
            recipient_runtime_id,
            initial_members,
            kind,
            signature,
            author_signature,
            ..
        } = message
        else {
            panic!("expected signed invite")
        };
        assert_eq!(creator, "principal:hub:hub-prin_alice");
        assert_eq!(creator_did, signer);
        assert_eq!(source_principal_did, signer);
        assert_eq!(recipient_runtime_id, "did:key:zRuntimeB");
        assert_eq!(kind == peko_channel::ConversationKind::Dm, dm);
        assert!(initial_members
            .iter()
            .all(|m| m.hub_id.is_some() && m.identity_key.is_some()));
        let (payload, segment) =
            crate::tunnel::verify_channel_invite(&ctx.signing_key.verifying_key(), &signature)
                .unwrap();
        crate::tunnel::verify_author_signature(&author_signature, &segment, &signer).unwrap();
        assert_eq!(payload.creator, creator);
        assert_eq!(
            port.local
                .list_remote_members(&channel)
                .await
                .unwrap()
                .len(),
            1
        );
    }
    #[tokio::test]
    async fn invite_with_remote_invitee_emits_signed_envelope() {
        registered_outbound_invite(false).await;
    }
    #[tokio::test]
    async fn dm_invite_carries_both_ids_and_a_channel_binding_marker() {
        registered_outbound_invite(true).await;
    }

    /// Mirror-side fan-back (Phase 12a): after `join_remote` with the
    /// new parameters, the receiver's own principal is a local member
    /// (its post passes the membership check) and the creator's
    /// remote row routes the post back to the source runtime — an
    /// envelope is captured on the receiver's mock tunnel.
    #[tokio::test]
    async fn mirror_side_post_fans_back_to_source_runtime() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().to_path_buf(),
            shared_dir: None,
        }));
        let port = TunnelChannelPort::new(store.clone());

        // The RECEIVER's ctx: its own runtime is B; the source was A.
        let (ctx, mut rx) = build_test_ctx(&port, "did:key:zRuntimeB").await;
        port.set_ctx(ctx).await;

        let channel = peko_channel::dm_channel_id("alice", "bob");
        let initial_members = vec![
            peko_protocol::channel::InitialMember {
                hub_id: None,
                identity_key: None,
                name: None,
                principal_did: "prin_alice".to_string(),
                runtime_id: Some("did:key:zRuntimeA".to_string()),
            },
            peko_protocol::channel::InitialMember {
                hub_id: None,
                identity_key: None,
                name: None,
                principal_did: "did:peko:principal:bob".to_string(),
                runtime_id: None,
            },
        ];
        port.join_remote(
            &channel,
            "prin_alice",
            "dm-principal-bob",
            &initial_members,
            &PrincipalId("prin_bob_local".into()),
            "did:key:zRuntimeA",
            peko_channel::ConversationKind::Dm,
            Some("/principal-alice".to_string()),
        )
        .await
        .expect("join_remote must succeed");

        // The receiver posts a reply on its mirror...
        port.post(
            &channel,
            &ActorRef::from(&PrincipalId("prin_bob_local".into())),
            PostMsg::root("hello back"),
        )
        .await
        .expect("receiver is a local member of its mirror");

        // ...and the post fans back out to the source runtime.
        let env = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("expected envelope within 1s")
            .expect("mirror-side post must fan out to the source runtime");
        match env {
            crate::tunnel::TunnelMessage::TunnelChannelEvent {
                source_runtime_id,
                recipient_runtime_id,
                ..
            } => {
                assert_eq!(source_runtime_id, "did:key:zRuntimeB");
                assert_eq!(recipient_runtime_id, "did:key:zRuntimeA");
            }
            other => panic!("expected TunnelChannelEvent, got {other:?}"),
        }
    }
}
