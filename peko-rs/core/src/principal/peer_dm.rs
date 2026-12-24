//! Peer DM channel auto-provisioning (agent-session paradigm, sprint
//! 3 Phase 10 — sprint 4 routing-id update).
//!
//! Every peer who gets a standing child session on first contact
//! ([`crate::principal::peer_children::ensure_peer_child`]) also gets a
//! 1:1 **DM channel** — the channel-tier home of that peer's
//! conversation with the principal:
//!
//! - routing id: new DMs use `dm_<sha256>` of both canonical actor addresses.
//!   Old ids remain readable; new principal sends never reuse recipient-only ids.
//! - display name: `dm-<peer_child_slug>` for all peer kinds (display
//!   convention, not routing — kept for `peko log` continuity and the
//!   `dm-…` prefix tests pin);
//! - `kind: dm` (ADR-082 D1) and the principal's binding: the peer
//!   child's `/`-path (`/<slug>`, bare form — the `sess:` scheme prefix
//!   is a display-side concern added by `compute_path` and the
//!   attribution stamps, never stored) with the fixed `human` wake
//!   policy;
//! - membership: the principal itself (the channel creator is
//!   auto-added as first member by `ChannelStore::create` — the
//!   responder's reply post and the `ChannelSend` tool both post with
//!   sender = the principal and require membership).
//!
//! ## Remote principals
//!
//! For `principal:<did>` peers this helper provisions the LOCAL
//! channel only. The cross-runtime half landed in sprint 3 Phase
//! 12a/12b: the caller side invites the peer's runtime via
//! `TunnelChannelPort::fanout_dm_invite` (from the principal branch
//! of `ChannelSend`, on first contact), and the receiver bootstraps
//! its mirror through `TunnelHost::dm_channel_mirror_bootstrap`.
//!
//! ## Concurrency
//!
//! `ensure_peer_child` runs on EVERY ingress, so the channel check
//! must be cheap and race-tolerant. The scan side is
//! `list_for_principal` + one `meta.json` read per channel (small;
//! channels per principal are few). The create side is NOT name- or
//! binding-checked by the store (`ChannelStore::create` mints a fresh
//! `ChannelId` when `CreateOpts::id` is `None`), so find-or-create is
//! serialized by a caller-supplied per-principal `Mutex` — the same
//! `session_creation_lock` the manager already uses to serialize
//! first-contact session work. Two concurrent first-contacts for the
//! same peer then cannot double-create.
//!
//! ## Live subscriber
//!
//! The caller fires the [`PeerDmSubscriberHook`] when (and only when)
//! this helper reports `created: true`; the daemon installs a hook
//! that forwards to
//! `ChannelBindingSupervisor::ensure_subscriber`, so the new channel
//! gets its subscriber (audit meter; a DM never wakes a run from there)
//! immediately — without waiting for the next boot sweep.
//!
//! ## Conversation home (Phase 11)
//!
//! Phase 11 routes the actual peer conversation onto the DM channel:
//! the ingress handlers post the inbound message attributed to the
//! peer ([`post_peer_dm_inbound`]) and the reply back as the
//! principal ([`post_peer_dm_reply`]); `peko log` reads the channel
//! log back through [`find_peer_dm_channel`]. The responder's
//! author-based skip rule (`daemon::channel_binding`) keeps it from
//! double-driving turns on these posts.

use std::sync::Arc;

use anyhow::Result;
use peko_auth::ActorRef;
use peko_channel::{ChannelId, ChannelPort, PostMsg};
use peko_session::manager::SessionManager;
use peko_subject::PrincipalId;
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, warn};

use crate::principal::peer_children::peer_child_slug;

/// Post-create kickoff for a freshly provisioned DM channel. The
/// daemon installs a closure forwarding to
/// `ChannelBindingSupervisor::ensure_subscriber`; a plain `Fn` keeps
/// `principal` free of any `daemon` module dependency.
pub(crate) type PeerDmSubscriberHook = Arc<dyn Fn(PrincipalId, ChannelId) + Send + Sync>;

/// Outcome of [`ensure_peer_dm_channel`]: the DM channel id and
/// whether THIS call created it (the hook fires only on `created`).
#[derive(Debug, Clone)]
pub(crate) struct PeerDmProvision {
    pub channel: ChannelId,
    pub created: bool,
}

/// Read the peer child's REAL slug back from session metadata (the
/// `-N` collision suffix case means the derived base slug is only a
/// fallback). Factored out of [`ensure_peer_dm_channel`] so the Phase
/// 12a cross-runtime DM mirror bootstrap
/// (`TunnelHost::dm_channel_mirror_bootstrap`) derives the
/// receiver-local binding from the same source of truth.
pub(crate) async fn peer_child_slug_readback(
    session_manager: &Arc<RwLock<SessionManager>>,
    child_id: &str,
    peer: &ActorRef,
) -> Result<String> {
    let metas = session_manager
        .write()
        .await
        .list_all_sessions(false)
        .await?;
    match metas
        .iter()
        .find(|m| m.session_id.to_string() == child_id)
        .and_then(|m| m.slug.clone())
    {
        Some(slug) => Ok(slug),
        // `ensure_peer_child` guarantees a slug was assigned; fall
        // back to the derived base slug if the metadata read somehow
        // comes up empty.
        None => peer_child_slug(peer),
    }
}

/// Find-or-create the peer's DM channel. Idempotent per peer: a
/// second call returns the same channel with `created: false`.
///
/// `child_id` is the peer's standing-child session id (the
/// [`crate::principal::peer_children::ensure_peer_child`] result); the
/// child's actual slug (which may carry a `-N` collision suffix) is
/// read back from session metadata so both the channel name and the
/// binding path track the real child. `lock` serializes the
/// find-or-create per principal (module docs, "Concurrency").
pub(crate) async fn ensure_peer_dm_channel(
    port: &Arc<dyn ChannelPort>,
    principal: &PrincipalId,
    peer: &ActorRef,
    child_id: &str,
    session_manager: &Arc<RwLock<SessionManager>>,
    lock: &Mutex<()>,
) -> Result<PeerDmProvision> {
    let slug = peer_child_slug_readback(session_manager, child_id, peer).await?;
    let name = format!("dm-{slug}");
    let binding = format!("/{slug}");

    let _guard = lock.lock().await;

    // Pair identity and each local principal's binding are ensured atomically.
    let me = port.actor_info(&ActorRef::from(principal)).await;
    let other = port.actor_info(peer).await;
    let expected = peko_channel::dm_channel_id(&me.dm_key(), &other.dm_key());
    let created = !port
        .list_for_principal(principal)
        .await?
        .contains(&expected);
    let channel = port.ensure_dm(principal, peer, &binding).await?;
    session_manager
        .read()
        .await
        .bind_session_channel(child_id, channel.as_str())
        .await?;
    tracing::info!(
        channel = %channel,
        name = %name,
        binding = %binding,
        peer = %peer,
        "peer DM channel provisioned"
    );
    Ok(PeerDmProvision { channel, created })
}

/// Find-only variant of [`ensure_peer_dm_channel`]: returns the
/// channel whose passive binding IS `binding` (the semantic identity,
/// not the display name), or `None` when the principal has no such
/// channel. Per-channel read failures (a partially written channel
/// dir) skip that channel rather than failing the whole scan.
///
/// Phase 11: used by `peko log` (`read_principal_log`) to locate the
/// peer's DM channel without provisioning one.
pub(crate) async fn find_peer_dm_channel(
    port: &Arc<dyn ChannelPort>,
    principal: &PrincipalId,
    binding: &str,
) -> Result<Option<ChannelId>> {
    let mut candidates = port.list_for_principal(principal).await?;
    candidates.sort_by_key(|c| !c.as_str().starts_with("dm_"));
    for candidate in candidates {
        match port.binding_for(&candidate, principal).await {
            Ok(Some(existing)) if existing.session == binding => {
                return Ok(Some(candidate));
            }
            Ok(_) => {}
            Err(e) => {
                debug!(
                    channel = %candidate,
                    "peer DM lookup: skipping channel with unreadable binding: {e}"
                );
            }
        }
    }
    Ok(None)
}

/// Phase 11: post a peer's inbound message to the DM channel,
/// attributed to the peer. `sender` stays the principal (the
/// channel's creator/member — the human peer is deliberately not a
/// member); `author` is the peer's ActorRef wire form
/// (`peer.to_string()`: `user:alice`, `user:local`, `principal:did:…`).
/// The ingress handler that posts it drives the turn itself.
pub(crate) async fn post_peer_dm_inbound(
    port: &Arc<dyn ChannelPort>,
    principal: &PrincipalId,
    channel: &ChannelId,
    author: &str,
    text: &str,
) -> Result<()> {
    post_peer_dm_inbound_attached(
        port,
        principal,
        channel,
        author,
        text,
        Vec::new(),
        None,
        None,
        None,
    )
    .await
}

/// [`post_peer_dm_inbound`] with the files the peer attached
/// (ADR-088 D3) and the answers it gives (ADR-114 D1).
/// Characters of a replied-to message quoted in a turn's input (ADR-126 D6).
pub(crate) const QUOTE_CHARS: usize = 280;

/// "replying to {author}: “…”" for post `msg_id` on `channel`, read from
/// this copy's log (ADR-126 D6); "replying to a message that isn't
/// loaded" when this copy does not hold it.
pub(crate) async fn replying_to(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    msg_id: &str,
    stopped: Option<&std::collections::HashSet<String>>,
) -> String {
    match port.find_post(channel, msg_id).await {
        // ADR-133 D10: a stopped actor's words are not quoted.
        Ok(Some((_, peko_channel::ChannelEvent::Posted { author, .. })))
            if stopped.is_some_and(|keys| {
                crate::principal::stopped_view::is_stopped(port, keys, &author)
            }) =>
        {
            format!(
                "replying to {}",
                crate::principal::stopped_view::HIDDEN_QUOTE
            )
        }
        Ok(Some((_, peko_channel::ChannelEvent::Posted { author, text, .. }))) => {
            let who = port
                .resolve_actor(&author)
                .await
                .ok()
                .and_then(|a| a.name)
                .unwrap_or(author);
            format!(
                "replying to {who}: “{}”",
                peko_channel::reactions::excerpt(&text, QUOTE_CHARS)
            )
        }
        _ => "replying to a message that isn't loaded".to_string(),
    }
}

/// The id of the message a person just posted on `channel` with `text`:
/// the newest such post in the last few lines of this copy's log, never a
/// reaction. The turn it starts names it, so the peko can react to it or
/// thread a reply onto it (ADR-126 D5).
pub(crate) async fn posted_id(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    text: &str,
) -> Option<String> {
    let page = port.peek_tail(channel, 20, None).await.ok()?;
    page.events
        .into_iter()
        .rev()
        .find_map(|(_, event)| match event {
            peko_channel::ChannelEvent::Posted {
                text: posted,
                msg_id: Some(id),
                react: None,
                ..
            } if posted == text => Some(id),
            _ => None,
        })
}

/// The note in front of a post's text in its turn (ADR-126 D5, D6):
/// `id msg_…`, `replying to …`, both, or nothing.
pub(crate) async fn post_note(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    msg_id: Option<&str>,
    reply_to: Option<&str>,
    stopped: Option<&std::collections::HashSet<String>>,
) -> Option<String> {
    let quote = match reply_to {
        Some(parent) => Some(replying_to(port, channel, parent, stopped).await),
        None => None,
    };
    match (msg_id, quote) {
        (Some(id), Some(quote)) => Some(format!("id {id}; {quote}")),
        (Some(id), None) => Some(format!("id {id}")),
        (None, quote) => quote,
    }
}

/// A DM post's text as its turn reads it (ADR-126 D5, D6):
/// `(id msg_…) {text}`, and for a reply to `reply_to`
/// `(id msg_…; replying to {author}: “…”) {text}`. The id is the one
/// `ChannelSend` takes as `parent` to react to the post or answer it. A
/// DM turn's input names no author: the conversation has one other member.
pub(crate) async fn dm_turn_text(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    msg_id: Option<&str>,
    reply_to: Option<&str>,
    text: &str,
) -> String {
    match post_note(port, channel, msg_id, reply_to, None).await {
        Some(note) => format!("({note}) {text}"),
        None => text.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_peer_dm_inbound_attached(
    port: &Arc<dyn ChannelPort>,
    principal: &PrincipalId,
    channel: &ChannelId,
    author: &str,
    text: &str,
    attachments: Vec<peko_protocol::channel::Attachment>,
    answers: Option<peko_protocol::channel::Answers>,
    reply_to: Option<&str>,
    about: Option<peko_protocol::channel::About>,
) -> Result<()> {
    // ADR-126 D6: a reply names the post it answers by its stable id.
    let msg = match reply_to {
        Some(parent) => match port.find_post(channel, parent).await? {
            Some((line, _)) => PostMsg::reply(line, text),
            None => anyhow::bail!("the message this replies to is not in the conversation"),
        },
        None => PostMsg::root(text),
    };
    port.post_attributed(
        channel,
        &ActorRef::from(principal),
        author,
        // ADR-155 D3: the post records what the message is about.
        msg.with_attachments(attachments)
            .with_answers(answers)
            .with_about(about),
    )
    .await?;
    Ok(())
}

/// ADR-155 D3: what a peko's post in its direct message `channel` is
/// about: what the newest message there that it did not write was about.
/// So a reply to a message about a conversation carries the same `about`,
/// and a reply to a message about nothing carries none.
pub(crate) async fn reply_about(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    principal: &PrincipalId,
) -> Option<peko_protocol::channel::About> {
    let me = port.actor_info(&ActorRef::from(principal)).await;
    let page = port.peek_tail(channel, 20, None).await.ok()?;
    page.events
        .into_iter()
        .rev()
        .find_map(|(_, event)| match event {
            peko_channel::ChannelEvent::Posted {
                author,
                react: None,
                about,
                ..
            } if author != me.address && author != principal.0 => Some(about),
            _ => None,
        })
        .flatten()
}

/// Phase 11: post the principal's reply back to the DM channel
/// (plain `post` — author = `principal.id`, e.g. `prin_<uuid>`).
///
/// `via` attribution: the reply projects the bound peer-child
/// session's own output, and the channel's binding names that
/// session's `/slug` path (`ensure_peer_dm_channel`), so it is
/// stamped here with the display-side `sess:` scheme prefix added
/// (matching `compute_path` output). Best-effort: a binding read
/// failure or a non-`/`-rooted binding leaves the post unattributed —
/// attribution never blocks the projection.
///
/// Warn-only on failure, mirroring the failure posture of the
/// responder's reply post (`daemon::channel_binding::ResponderInner`):
/// the reply has already been delivered over the IPC stream; the
/// channel row is the durable projection, not the delivery mechanism.
/// A reply that posts nothing (empty, `NO_REPLY`, or in a group only
/// saying nothing is needed: [`super::quiet_reply`]) is skipped, as in the
/// group responder.
/// The readable text of a card posted without a reply: one line per
/// question, its choices after it (ADR-114 D2).
pub(crate) fn questions_text(ask: &peko_protocol::channel::Ask) -> String {
    ask.questions
        .iter()
        .map(|q| {
            if q.options.is_empty() {
                q.text.clone()
            } else {
                format!("{} ({})", q.text, q.options.join(" / "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

tokio::task_local! {
    /// ADR-134 D9: whom the turn whose reply is posted acted for
    /// (`owner` / `visitor`), set by the path that drove it.
    pub(crate) static REPLY_ACTED_FOR: Option<String>;
    /// ADR-148: set around a post the runtime writes in the peko's place,
    /// so the post carries its notice mark.
    pub(crate) static RUNTIME_NOTICE: Option<peko_protocol::channel::Notice>;
}

/// The notice mark for a post made now (ADR-148): the one a caller set
/// with [`RUNTIME_NOTICE`], else the mark of the fixed line a person gets
/// when a reply to them was withheld twice (that line reaches its post
/// through every path a turn's final text takes).
pub(crate) fn notice_for(text: &str) -> Option<peko_protocol::channel::Notice> {
    RUNTIME_NOTICE
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .or_else(|| {
            (text == super::child_turns::WITHHELD_REPLY).then(|| {
                peko_protocol::channel::Notice::new(peko_protocol::channel::NOTICE_REPLY_WITHHELD)
            })
        })
}

pub(crate) async fn post_peer_dm_reply(
    port: &Arc<dyn ChannelPort>,
    principal: &PrincipalId,
    channel: &ChannelId,
    text: &str,
) -> super::reply_options::ReplyExtras {
    use super::reply_options::ReplyExtras;
    // ADR-095 D7: a turn keeps the id its DM had when it began. Signing
    // in or out meanwhile moved the DM; the reply follows it.
    let channel = &port.forwarded(channel).await;
    // Suggested replies the run staged with `Suggest` (ADR-093 D3) and
    // questions it staged with `Ask` (ADR-114 D2) go on this post; a run
    // without a reply drops them.
    let extras = super::reply_options::take(port.as_ref(), channel, principal).await;
    let group = matches!(
        port.conversation_kind(channel).await,
        Ok(peko_channel::ConversationKind::Group)
    );
    // A run that asked questions and said nothing else still asks
    // (ADR-114 D2): the card goes out, its text listing the questions.
    let text = match (
        super::quiet_reply::postable(text, group),
        extras.ask.as_ref(),
    ) {
        (Some(text), _) => text.to_string(),
        (None, Some(ask)) => questions_text(ask),
        (None, None) => return ReplyExtras::default(),
    };
    let text = text.as_str();
    let via = port
        .binding_for(channel, principal)
        .await
        .ok()
        .flatten()
        .map(|b| b.session)
        .filter(|session| session.starts_with('/'))
        .map(|session| format!("{}{}", peko_session::path::SCHEME_PREFIX, session));
    // ADR-155 D3: a reply to a message about a conversation is about it
    // too, so a client shows the two together.
    let about = if group {
        None
    } else {
        reply_about(port.as_ref(), channel, principal).await
    };
    let mut msg = PostMsg::root(text)
        .with_options(extras.options.clone())
        .with_ask(extras.ask.clone())
        .with_notice(notice_for(text))
        .with_about(about.clone());
    msg.via = via.clone();
    msg.acted_for = REPLY_ACTED_FOR.try_with(Clone::clone).ok().flatten();
    let plain = extras != ReplyExtras::default();
    match port.post(channel, &ActorRef::from(principal), msg).await {
        Ok(_) => extras,
        // The reply matters more than what rides on it: post it plain.
        Err(e) if plain => {
            warn!(
                channel = %channel,
                "reply options or questions refused ({e}); posting the reply without them"
            );
            let mut msg = PostMsg::root(text).with_about(about);
            msg.via = via;
            if let Err(e) = port.post(channel, &ActorRef::from(principal), msg).await {
                warn!(
                    channel = %channel,
                    "peer DM reply projection failed (reply already delivered): {e}"
                );
            }
            ReplyExtras::default()
        }
        Err(e) => {
            warn!(
                channel = %channel,
                "peer DM reply projection failed (reply already delivered): {e}"
            );
            ReplyExtras::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::peer_children::ensure_peer_child;
    use peko_channel::{ChannelConfig, ChannelStore};

    async fn fixture() -> (
        tempfile::TempDir,
        Arc<RwLock<SessionManager>>,
        Arc<ChannelStore>,
        Arc<dyn ChannelPort>,
        Mutex<()>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let manager = SessionManager::new().with_sessions_dir_internal(dir.path().join("sessions"));
        let store = Arc::new(ChannelStore::new(ChannelConfig {
            runtime_dir: dir.path().join("runtime"),
            shared_dir: None,
        }));
        let port: Arc<dyn ChannelPort> = store.clone();
        (
            dir,
            Arc::new(RwLock::new(manager)),
            store,
            port,
            Mutex::new(()),
        )
    }

    fn owner() -> ActorRef {
        ActorRef::User("local".into())
    }

    fn principal_id() -> PrincipalId {
        PrincipalId("prin_self".to_string())
    }

    #[tokio::test]
    async fn creates_dm_channel_named_and_bound_to_the_peer_child() {
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();

        let provision =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();
        assert!(provision.created);

        // Name + binding track the peer child.
        let binding = store
            .binding_for(&provision.channel, &principal_id())
            .await
            .unwrap()
            .map(|b| b.session);
        assert_eq!(binding.as_deref(), Some("/user-alice"));
        let membership = store.membership(&provision.channel).await.unwrap();
        assert_eq!(membership.name, "dm-user-alice");
        // The principal is a member (creator auto-added) — the
        // responder's reply post + ChannelSend both require it.
        let members = store.list_members(&provision.channel).await.unwrap();
        assert_eq!(members, vec![ActorRef::from(&principal_id()), peer.clone()]);
    }

    #[tokio::test]
    async fn suffixed_child_slug_tracks_through_to_channel_name_and_binding() {
        let (_dir, manager, store, port, lock) = fixture().await;
        // Two peers whose ids sanitize to the same base slug: the
        // second gets a `-2` child, and its DM channel must follow.
        let peer_a = ActorRef::User("foo-bar".into());
        let peer_b = ActorRef::User("foo bar".into());
        let a_id = ensure_peer_child("root", &peer_a, &manager).await.unwrap();
        let b_id = ensure_peer_child("root", &peer_b, &manager).await.unwrap();

        let a = ensure_peer_dm_channel(&port, &principal_id(), &peer_a, &a_id, &manager, &lock)
            .await
            .unwrap();
        let b = ensure_peer_dm_channel(&port, &principal_id(), &peer_b, &b_id, &manager, &lock)
            .await
            .unwrap();
        assert_ne!(a.channel, b.channel);
        assert_eq!(
            store
                .binding_for(&a.channel, &principal_id())
                .await
                .unwrap()
                .map(|b| b.session)
                .as_deref(),
            Some("/user-foo-bar")
        );
        assert_eq!(
            store
                .binding_for(&b.channel, &principal_id())
                .await
                .unwrap()
                .map(|b| b.session)
                .as_deref(),
            Some("/user-foo-bar-2")
        );
        assert_eq!(
            store.membership(&b.channel).await.unwrap().name,
            "dm-user-foo-bar-2"
        );
    }

    /// ADR-126 D5: a DM turn names the person's post by its id — the
    /// newest one with that text, never a reaction — so a second request
    /// to react lands on the second message, not the first.
    #[tokio::test]
    async fn a_dm_turn_names_the_post_it_answers() {
        let (_dir, manager, _store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let dm = ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
            .await
            .unwrap()
            .channel;
        let author = peer.to_string();
        post_peer_dm_inbound(&port, &principal_id(), &dm, &author, "react only please")
            .await
            .unwrap();
        let first = posted_id(port.as_ref(), &dm, "react only please")
            .await
            .unwrap();
        post_peer_dm_inbound(&port, &principal_id(), &dm, &author, "react only please")
            .await
            .unwrap();
        let second = posted_id(port.as_ref(), &dm, "react only please")
            .await
            .unwrap();
        assert_ne!(first, second, "the newest post with that text");
        assert_eq!(posted_id(port.as_ref(), &dm, "never said").await, None);

        assert_eq!(
            dm_turn_text(port.as_ref(), &dm, Some(&second), None, "react only please").await,
            format!("(id {second}) react only please")
        );
        let reply = dm_turn_text(port.as_ref(), &dm, Some("msg_x"), Some(&first), "this one").await;
        assert!(
            reply.starts_with("(id msg_x; replying to ") && reply.ends_with("”) this one"),
            "{reply}"
        );
        assert_eq!(
            dm_turn_text(port.as_ref(), &dm, None, None, "hi").await,
            "hi"
        );
    }

    #[tokio::test]
    async fn second_call_is_idempotent() {
        let (_dir, manager, _store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();

        let first =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();
        let second =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();
        assert!(first.created);
        assert!(!second.created);
        assert_eq!(first.channel, second.channel);
        assert_eq!(
            port.list_for_principal(&principal_id())
                .await
                .unwrap()
                .len(),
            1,
            "idempotent ensure must not create a second channel"
        );
    }

    /// Concurrent first-contact ensures for the same peer (the two
    /// racing IPC/A2A arrivals case) produce exactly ONE channel when
    /// the caller serializes on the shared per-principal lock.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_ensures_create_exactly_one_channel() {
        let (_dir, manager, _store, port, _lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();

        let shared_lock = Arc::new(Mutex::new(()));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let port = Arc::clone(&port);
            let manager = Arc::clone(&manager);
            let lock = Arc::clone(&shared_lock);
            let principal_id = principal_id();
            let peer = peer.clone();
            let child_id = child_id.clone();
            handles.push(tokio::spawn(async move {
                ensure_peer_dm_channel(&port, &principal_id, &peer, &child_id, &manager, &lock)
                    .await
            }));
        }
        let results = futures::future::join_all(handles).await;
        let channels: std::collections::HashSet<ChannelId> = results
            .into_iter()
            .map(|r| r.unwrap().unwrap().channel)
            .collect();
        assert_eq!(
            channels.len(),
            1,
            "all ensures must converge on one channel"
        );
        assert_eq!(
            port.list_for_principal(&principal_id())
                .await
                .unwrap()
                .len(),
            1
        );
    }

    /// The owner peer (`user:local`) provisions `dm-local-user` bound
    /// to `/local-user` — the privileged owner child.
    #[tokio::test]
    async fn owner_peer_dm_uses_local_user_slug() {
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = owner();
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();

        let provision =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();
        assert!(provision.created);
        assert_eq!(
            store
                .binding_for(&provision.channel, &principal_id())
                .await
                .unwrap()
                .map(|b| b.session)
                .as_deref(),
            Some("/local-user")
        );
        assert_eq!(
            store.membership(&provision.channel).await.unwrap().name,
            "dm-local-user"
        );
    }

    // -- Phase 11: find-only lookup + post helpers ---------------------

    /// `find_peer_dm_channel` hits on the provisioned binding and
    /// misses on an unknown one — without creating anything.
    #[tokio::test]
    async fn find_peer_dm_channel_hit_and_miss() {
        let (_dir, manager, _store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();

        // Miss: nothing provisioned yet.
        assert!(find_peer_dm_channel(&port, &principal_id(), "/user-alice")
            .await
            .unwrap()
            .is_none());

        let provision =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();

        // Hit on the binding.
        assert_eq!(
            find_peer_dm_channel(&port, &principal_id(), "/user-alice")
                .await
                .unwrap(),
            Some(provision.channel.clone())
        );
        // Still a miss for a different binding; no new channels created.
        assert!(find_peer_dm_channel(&port, &principal_id(), "/user-bob")
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            port.list_for_principal(&principal_id())
                .await
                .unwrap()
                .len(),
            1
        );
    }

    /// `post_peer_dm_inbound` writes the peer's ActorRef wire form as
    /// the event author while `sender` remains the principal; a
    /// follow-up `post_peer_dm_reply` lands as the principal.
    #[tokio::test]
    async fn post_helpers_land_with_expected_authors() {
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let provision =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();

        post_peer_dm_inbound(
            &port,
            &principal_id(),
            &provision.channel,
            &peer.to_string(),
            "hello there",
        )
        .await
        .unwrap();
        post_peer_dm_reply(&port, &principal_id(), &provision.channel, "hi alice").await;

        let events = store
            .peek(&provision.channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        let posted: Vec<(String, String)> = events
            .iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { author, text, .. } => {
                    Some((author.clone(), text.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            posted,
            vec![
                ("user:local:alice".to_string(), "hello there".to_string()),
                (
                    "principal:local:prin_self".to_string(),
                    "hi alice".to_string()
                ),
            ]
        );
    }

    /// ADR-148: a line the runtime writes in the peko's place is posted
    /// with its notice mark; what the peko wrote carries none.
    #[tokio::test]
    async fn a_runtime_line_is_posted_as_a_notice() {
        use peko_protocol::channel::{Notice, NOTICE_CONVERSATION_PAUSED, NOTICE_REPLY_WITHHELD};
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let provision =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();
        post_peer_dm_reply(&port, &principal_id(), &provision.channel, "hi alice").await;
        post_peer_dm_reply(
            &port,
            &principal_id(),
            &provision.channel,
            crate::principal::child_turns::WITHHELD_REPLY,
        )
        .await;
        let paused = Notice::new(NOTICE_CONVERSATION_PAUSED).with("until", "2026-12-10T00:00:00Z");
        RUNTIME_NOTICE
            .scope(
                Some(paused.clone()),
                post_peer_dm_reply(
                    &port,
                    &principal_id(),
                    &provision.channel,
                    "This conversation is paused until Thursday.",
                ),
            )
            .await;

        let events = store
            .peek(&provision.channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        let marks: Vec<Option<Notice>> = events
            .iter()
            .filter(|ev| ev.is_message())
            .map(|ev| ev.notice().cloned())
            .collect();
        assert_eq!(
            marks,
            vec![None, Some(Notice::new(NOTICE_REPLY_WITHHELD)), Some(paused)]
        );
        // A line without the mark is byte-identical to before; a marked
        // one reads back, and an older reader still gets its text.
        let line = serde_json::to_value(events.last().unwrap()).unwrap();
        assert_eq!(line["notice"]["code"], "conversation_paused");
        assert_eq!(line["notice"]["args"]["until"], "2026-12-10T00:00:00Z");
        assert!(serde_json::to_value(&events[0])
            .unwrap()
            .get("notice")
            .is_none());
    }

    /// ADR-095 D7: a reply addressed to the id a DM had before the person
    /// signed in lands in the DM where it lives now.
    #[tokio::test]
    async fn a_reply_follows_a_dm_that_moved_mid_turn() {
        let (_dir, manager, store, port, lock) = fixture().await;
        store.ensure_local_user("did:key:zHere").await.unwrap();
        let peer = owner();
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let before =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap()
                .channel;

        store
            .link_local_user("did:key:zHere", "acct")
            .await
            .unwrap();
        let moved = store.rekey_local_user_dms().await.unwrap();
        assert_eq!(moved.len(), 1);
        let after = moved[0].1.clone();
        assert_ne!(before, after);

        post_peer_dm_reply(&port, &principal_id(), &before, "still here").await;

        let texts: Vec<String> = store
            .peek(&after, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["still here".to_string()]);
    }

    /// Empty/whitespace replies are skipped (mirror of the
    /// responder's own guard) — no event lands.
    #[tokio::test]
    async fn post_peer_dm_reply_skips_empty_text() {
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let provision =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap();

        post_peer_dm_reply(&port, &principal_id(), &provision.channel, "   ").await;
        post_peer_dm_reply(&port, &principal_id(), &provision.channel, "NO_REPLY").await;

        let events = store
            .peek(&provision.channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        assert!(
            events
                .iter()
                .all(|ev| !matches!(ev, peko_channel::ChannelEvent::Posted { .. })),
            "a whitespace or NO_REPLY reply must not land in the channel log"
        );
    }

    /// ADR-114 D2: a run that asked and then said nothing (`NO_REPLY`, or
    /// an empty reply) still posts its card, its text listing the
    /// questions; with a reply, the card rides the reply.
    #[tokio::test]
    async fn questions_go_out_even_without_a_reply() {
        use crate::principal::reply_options;
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let channel =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap()
                .channel;
        post_peer_dm_inbound(
            &port,
            &principal_id(),
            &channel,
            &peer.to_string(),
            "plan it",
        )
        .await
        .unwrap();
        let ask = peko_protocol::channel::Ask {
            for_actor: None,
            questions: vec![
                peko_protocol::channel::Question {
                    text: "Which day?".into(),
                    options: vec!["Tue".into(), "Thu".into()],
                    multi: false,
                },
                peko_protocol::channel::Question {
                    text: "Anything else?".into(),
                    options: Vec::new(),
                    multi: false,
                },
            ],
        };
        reply_options::stage_ask(port.as_ref(), &channel, &principal_id(), Some(ask.clone())).await;
        let sent = post_peer_dm_reply(&port, &principal_id(), &channel, "NO_REPLY").await;
        assert_eq!(sent.ask.as_ref(), Some(&ask));
        reply_options::stage_ask(port.as_ref(), &channel, &principal_id(), Some(ask.clone())).await;
        post_peer_dm_reply(&port, &principal_id(), &channel, "A couple of things:").await;

        let posts: Vec<(String, bool)> = store
            .peek(&channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { text, ask, .. } => Some((text, ask.is_some())),
                _ => None,
            })
            .collect();
        assert_eq!(
            posts,
            vec![
                ("plan it".to_string(), false),
                ("Which day? (Tue / Thu)\nAnything else?".to_string(), true),
                ("A couple of things:".to_string(), true),
            ]
        );
    }

    /// ADR-093 D3: the reply carries what the run staged with `Suggest`
    /// (after the person's message), and returns it; an empty reply
    /// drops the staged options instead of saving them for later.
    #[tokio::test]
    async fn the_reply_carries_staged_options_once() {
        use crate::principal::reply_options;
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = ActorRef::User("alice".into());
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let channel =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap()
                .channel;
        post_peer_dm_inbound(&port, &principal_id(), &channel, &peer.to_string(), "ship?")
            .await
            .unwrap();

        let two = vec!["Ship it".to_string(), "Hold off".into()];
        reply_options::stage(port.as_ref(), &channel, &principal_id(), two.clone()).await;
        let sent = post_peer_dm_reply(&port, &principal_id(), &channel, "Ship today?").await;
        assert_eq!(sent.options, two);
        reply_options::stage(port.as_ref(), &channel, &principal_id(), two.clone()).await;
        assert!(post_peer_dm_reply(&port, &principal_id(), &channel, " ")
            .await
            .options
            .is_empty());
        let later = post_peer_dm_reply(&port, &principal_id(), &channel, "Done.").await;
        assert!(later.options.is_empty(), "dropped, not kept: {later:?}");

        let options: Vec<(String, Vec<String>)> = store
            .peek(&channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { text, options, .. } => Some((text, options)),
                _ => None,
            })
            .collect();
        assert_eq!(
            options,
            vec![
                ("ship?".to_string(), vec![]),
                ("Ship today?".to_string(), two),
                ("Done.".to_string(), vec![]),
            ]
        );
    }

    /// ADR-155 D3: the owner's post records what the message is about,
    /// the peko's reply to it carries the same, and a reply to a later
    /// message about nothing carries none.
    #[tokio::test]
    async fn the_post_and_its_reply_record_what_the_message_is_about() {
        let (_dir, manager, store, port, lock) = fixture().await;
        let peer = owner();
        let child_id = ensure_peer_child("root", &peer, &manager).await.unwrap();
        let channel =
            ensure_peer_dm_channel(&port, &principal_id(), &peer, &child_id, &manager, &lock)
                .await
                .unwrap()
                .channel;
        let about = peko_protocol::channel::About {
            channel_id: "dm_with_jun".into(),
            msg_id: None,
        };
        post_peer_dm_inbound_attached(
            &port,
            &principal_id(),
            &channel,
            &peer.to_string(),
            "catch me up",
            Vec::new(),
            None,
            None,
            Some(about.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            reply_about(port.as_ref(), &channel, &principal_id()).await,
            Some(about.clone())
        );
        post_peer_dm_reply(&port, &principal_id(), &channel, "Jun asked about Friday.").await;
        // The peko's own post does not hide what it answers.
        assert_eq!(
            reply_about(port.as_ref(), &channel, &principal_id()).await,
            Some(about.clone())
        );
        post_peer_dm_inbound(
            &port,
            &principal_id(),
            &channel,
            &peer.to_string(),
            "thanks",
        )
        .await
        .unwrap();
        assert_eq!(
            reply_about(port.as_ref(), &channel, &principal_id()).await,
            None
        );
        post_peer_dm_reply(&port, &principal_id(), &channel, "Any time.").await;

        let posts: Vec<(String, Option<peko_protocol::channel::About>)> = store
            .peek(&channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { text, about, .. } => Some((text, about)),
                _ => None,
            })
            .collect();
        assert_eq!(
            posts,
            vec![
                ("catch me up".to_string(), Some(about.clone())),
                ("Jun asked about Friday.".to_string(), Some(about.clone())),
                ("thanks".to_string(), None),
                ("Any time.".to_string(), None),
            ]
        );
        // What leaves this computer in a history page keeps it.
        let portable = peko_channel::portable_post(
            store
                .peek(&channel, &peko_channel::Checkpoint::default())
                .await
                .unwrap()
                .into_iter()
                .find(|ev| ev.about().is_some())
                .unwrap(),
            "user:hub:me".into(),
        );
        assert_eq!(portable.about(), Some(&about));
    }
}
