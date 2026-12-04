//! `ChannelSend` — `peko_channel_send` tool impl.
//!
//! Sprint 4 unification: this tool replaces both the pre-PR bare
//! `ChannelSend` AND the `send_peer` tool. The LLM-facing shape is a
//! single tool with one parameter (`channel`) whose wire form
//! selects the dispatch:
//!
//! | Wire form             | Kind       | Tool semantics                                     |
//! |-----------------------|------------|-----------------------------------------------------|
//! | `chan_<8 base36>`     | Bare       | Plain fire-and-forget post (backward compat)        |
//! | `principal:local:<id>` / `principal:hub:<id>`     | Principal  | Post on the pair's DM channel and return (ADR-072)  |
//! | `user:<id>`           | User       | Fire-and-forget note via peer messenger             |
//! | `group:<slug>`        | Group      | Fire-and-forget post (the LLM has bound a group)    |
//!
//! Symmetric counterpart of `ChannelReadTool`
//! (`tools/builtin/channel/channel_read.rs`). The principal boundary
//! is enforced at the `ChannelPort` call site; this tool itself
//! dispatches to:
//!
//! - `ChannelPort::post` for Bare / Group / Principal (`execute_local`
//!   posts on both principals' DM channels; `execute_remote` posts on
//!   the caller's and lets the runtime outbox deliver it).
//!
//! No branch waits for an answer: posting never wakes another principal
//! (ADR-072). An answer is a later post the caller reads with
//! `ChannelRead` (optionally `watch: true`).
//! - `crate::principal::messenger::global_messenger()` for the User
//!   branch (fire-and-forget note, gated to the originating user).
//!
//! ## Principal-scoped registration
//!
//! The caller DID stays bound to the principal. Production
//! tools resolve the current tunnel context from shared runtime services
//! per invocation, including tunnel connections made after installation.

use std::sync::{Arc, Weak};

use anyhow::Result;
use async_trait::async_trait;
use peko_auth::ActorRef;
use peko_channel::{ChannelError, ChannelEvent, ChannelPort, Checkpoint, PostMsg};
use peko_protocol::channel::{ChannelId as ProtoChannelId, ChannelKind as ProtoChannelKind};
use peko_session::events::MessageSource;
use peko_subject::{PrincipalDID, PrincipalId};
use peko_tools_core::Tool;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::extensions::framework::core::ExtensionServices;
use crate::principal::Principal;
use crate::tunnel::cross_runtime::CrossRuntimeA2aCtx;
use crate::tunnel::hub_directory::{AgentResolution, ResolvedExposure};

/// Wire name registered with the ToolingRuntime.
pub const CHANNEL_SEND_TOOL_NAME: &str = "ChannelSend";

// ---------------------------------------------------------------------------
// ChannelSendArgs / ChannelSendResult — wire shapes (sprint 4 rename)
// ---------------------------------------------------------------------------

/// Arguments for the `ChannelSend` tool.
///
/// `channel` is a [`ChannelId`] wire form that selects the dispatch
/// branch (see module docs). `text` is the message body. `parent`
/// is the TaskId of the message being replied to (`None` for root).
///
/// The user branch carries an optional `label` for the delivered
/// note (`📨 [<label>] <text>`); defaults to the calling agent's
/// name. Ignored on bare / principal / group branches.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelSendArgs {
    /// Actor reference (`principal:<ref>`, `user:<id>`, `visitor:<id>`) or
    /// conversation ID (`chan_*`, `dm_*`, `group:<slug>`).
    #[serde(rename = "to")]
    pub channel: String,
    /// Message body. Bare / Group: posted as-is. Principal: posted
    /// to the pair's DM channel. User: becomes the note text.
    pub text: String,
    /// Human-note branch only: short label for the delivered note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Bare / Group branch only: TaskId of the message being replied
    /// to; omit to post a root message. Actor references reject this field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// Result of a `ChannelSend` execution. The principal branch returns
/// at once with the post's `id` on the caller's DM channel (an answer
/// is a later post there, read with `ChannelRead`); the bare / group
/// branches populate `task_id` (wire name `id`, the same event id
/// ChannelRead reports) with the line number assigned in the channel's
/// JSONL; the user branch populates `response` with a delivery
/// confirmation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelSendResult {
    pub success: bool,
    #[serde(rename = "to", skip_serializing_if = "Option::is_none", default)]
    pub target: Option<String>,
    /// User: a delivery confirmation. Empty otherwise.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub response: String,
    /// The line the post was assigned in the channel's log — its event
    /// `id` (Principal: on the caller's DM channel, `dm_channel`). Empty
    /// on the user branch.
    #[serde(rename = "id", skip_serializing_if = "String::is_empty", default)]
    pub task_id: String,
    /// Principal branch only: the caller's standing child session
    /// for the peer. Empty on bare / group / user branches.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub session_id: String,
    /// Which dispatch branch handled the send: `"bare"` | `"principal"`
    /// | `"user"` | `"group"`. `None` on errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Echo of the resolved channel id (post-`ChannelId::parse`).
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub channel: String,
    /// Principal branch: the caller's DM channel with the target, where
    /// the request is recorded and the reply will appear.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub dm_channel: Option<String>,
    /// Principal branch: `delivered` (the target has the message) or
    /// `queued` (another runtime has not confirmed it yet; it is resent
    /// until it does).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub delivery: Option<String>,
    /// Principal branch: how the reply comes back.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// How long a send to another runtime waits for its delivery receipt
/// before reporting the message as queued.
const DELIVERY_CONFIRM_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// What a principal-branch send tells the caller about answers.
const REPLY_NOTE: &str = "Posted. Posting does not wake the other principal; it sees the \
     message the next time it reads the channel. Its answer, if any, arrives on dm_channel: \
     read it later with ChannelRead, or call ChannelRead with watch: true to wait for the next \
     post there.";

// ---------------------------------------------------------------------------
// ChannelSendTool
// ---------------------------------------------------------------------------

/// `ChannelSend` tool — message a peer, user, or group channel.
///
/// Replaces the pre-PR `ChannelSend` (bare post) AND the `send_peer`
/// tool (principal / user branch) with one LLM-facing surface. The
/// LLM picks the dispatch branch by choosing the channel id's wire
/// form (see module docs).
///
/// Principal-scoped construction carries the caller's principal DID — the
/// F37 funnel's `ToolContext` does NOT carry the caller DID, so the
/// tool needs it bound at registration time. This eliminates the
/// "caller masquerades as a user" audit foot-gun the legacy `a2a_send`
/// had when `caller_principal_did` was unset.
///
/// The addressing context is installed before tunnel setup. Its local-first
/// directory resolves offline actors; tunnel setup adds signed Hub resolution
/// and remote transport. Bare test adapters can omit it and reject actor sends.
pub struct ChannelSendTool {
    /// File-backed channel port (the same handle the daemon holds on
    /// `AppState`). Required for every branch.
    port: Arc<dyn ChannelPort>,
    /// The local principal's stable DID. Bound at construction from
    /// principal (resolved via `Principal::did()` at installation).
    caller_principal_did: String,
    /// The local runtime's cross-runtime context. `None` when the
    /// tunnel never started (test harnesses, offline daemons): the
    /// bare / group / user branches still work — only principal
    /// targets need this.
    cross_runtime: Option<Arc<CrossRuntimeA2aCtx>>,
    /// Production bindings read the current tunnel service per invocation.
    services: Option<Weak<ExtensionServices>>,
}

impl ChannelSendTool {
    /// Build a `ChannelSendTool` bound to a specific caller principal
    /// WITHOUT the cross-runtime context. The bare / group / user
    /// branches work; principal targets return a structured error.
    /// Runtime installation adds a live service binding to this adapter.
    #[must_use]
    pub fn new_local_only(port: Arc<dyn ChannelPort>, caller_principal_did: String) -> Self {
        Self {
            port,
            caller_principal_did,
            cross_runtime: None,
            services: None,
        }
    }

    pub(crate) fn with_services(mut self, services: Weak<ExtensionServices>) -> Self {
        self.services = Some(services);
        self
    }

    fn cross_runtime_context(&self) -> Option<Arc<CrossRuntimeA2aCtx>> {
        match &self.services {
            Some(services) => services
                .upgrade()?
                .cross_runtime_a2a_ctx()
                .and_then(|ctx| Arc::downcast::<CrossRuntimeA2aCtx>(ctx).ok()),
            None => self.cross_runtime.clone(),
        }
    }

    /// Encode an error into the standard `ChannelSendResult` JSON
    /// shape. Mirrors the pre-PR `SendPeerTool::error_value`.
    fn error_value(&self, kind: &str, err: &str) -> serde_json::Value {
        let result = ChannelSendResult {
            success: false,
            target: None,
            response: String::new(),
            task_id: String::new(),
            session_id: String::new(),
            kind: Some(kind.to_string()),
            channel: String::new(),
            dm_channel: None,
            delivery: None,
            note: None,
            error: Some(err.to_string()),
        };
        serde_json::to_value(result).expect("ChannelSendResult must serialize to JSON")
    }

    /// User branch: append a labeled note to a user's conversational
    /// session via the peer-messenger port. Fire-and-forget — users do
    /// not reply synchronously; the note appears in their next turn.
    ///
    /// ADR-078: attribution comes from the run's stamp. A note an owner
    /// run sends, or one a run sends back to the actor it serves, keeps
    /// the agent's label. A note a non-owner run sends to anyone else
    /// carries a runtime-written `via <actor> (<trust>)` label the model
    /// cannot override, so the recipient knows on whose behalf it came.
    #[allow(clippy::too_many_arguments)]
    async fn execute_user_target(
        messenger: &dyn crate::principal::messenger::PeerMessenger,
        principal_id: &str,
        session_id: &str,
        agent_label: Option<&str>,
        label: Option<&str>,
        target: &ActorRef,
        message: &str,
        acting_for: &peko_tools_core::ActingFor,
    ) -> serde_json::Value {
        let user_error = |err: String| {
            serde_json::to_value(ChannelSendResult {
                success: false,
                target: Some(target.to_string()),
                response: String::new(),
                task_id: String::new(),
                session_id: String::new(),
                kind: Some(target.kind().to_string()),
                channel: String::new(),
                dm_channel: None,
                delivery: None,
                note: None,
                error: Some(err),
            })
            .expect("ChannelSendResult must serialize to JSON")
        };

        let to_actor =
            peko_channel::ActorInfo::from_subject(target, None).address == acting_for.actor;
        // The address is the one a reply goes back to; the name is how the
        // person receiving the note (and their own turn) knows whom it is
        // about without working it out.
        let attributed = (!acting_for.is_owner() && !to_actor).then(|| {
            let name = acting_for
                .name
                .as_deref()
                .map(|n| format!(" \"{}\"", n.replace(['"', '[', ']', '\n'], " ")))
                .unwrap_or_default();
            format!(
                "via {}{name} ({})",
                acting_for.actor,
                acting_for.trust.as_str()
            )
        });
        // The label the person sees: the runtime's attribution, else the
        // model's label, else a readable agent name. An agent id that is a
        // DID means nothing to a person and is not shown.
        let shown = match &attributed {
            Some(attributed) => Some(attributed.as_str()),
            None => label
                .filter(|l| !l.is_empty())
                .or(agent_label.filter(|l| !l.is_empty() && !l.starts_with("did:"))),
        };
        // The session copy always carries a label: the agent in that
        // conversation reads the note as a user-role message and needs to
        // know it came from an agent, not from the person.
        let note = format!("📨 [{}] {message}", shown.unwrap_or("agent"));
        let display = shown.is_none().then_some(message);
        let caller_label = format!("agent {session_id}");
        match messenger
            .deliver_note(
                principal_id,
                target,
                &note,
                display,
                MessageSource::Agent,
                Some(&caller_label),
            )
            .await
        {
            Ok(true) => serde_json::to_value(ChannelSendResult {
                success: true,
            target: Some(target.to_string()),
                response: format!(
                    "Delivered as a note to {target}'s conversational session. Users do not \
                     reply synchronously — it appears in their next turn."
                ),
                task_id: String::new(),
                session_id: String::new(),
                kind: Some(target.kind().to_string()),
                channel: String::new(),
                dm_channel: None,
                delivery: None,
                note: None,
                error: None,
            })
            .expect("ChannelSendResult must serialize to JSON"),
            Ok(false) => user_error(format!(
                "ChannelSend: {target} has no conversational session yet; the note was not delivered"
            )),
            Err(e) => user_error(format!("ChannelSend: note delivery failed: {e}")),
        }
    }

    /// Local principal branch: both principals share one pair DM with
    /// independent session bindings. Posting starts no run (ADR-072).
    async fn execute_local(
        &self,
        ctx: &CrossRuntimeA2aCtx,
        caller: &Arc<Principal>,
        resolution: &AgentResolution,
        message: &str,
        via: Option<String>,
        options: Vec<String>,
    ) -> Result<serde_json::Value> {
        let target_did = resolution.agent_did.as_str();
        let target = match ctx
            .principal_manager
            .get(PrincipalId(resolution.local_id.clone()))
            .await
        {
            Some(target) => Some(target),
            None => ctx.principal_manager.find_by_did(target_did).await,
        };
        let Some(target) = target else {
            return Ok(self.error_value(
                "principal",
                "target principal is not loaded on this runtime",
            ));
        };
        anyhow::ensure!(
            target.did().await.0 == target_did,
            "Directory instance does not match the resolved principal identity"
        );

        {
            let config = target.config.read().await;
            if matches!(config.exposure, peko_auth::Exposure::Private) {
                peko_auth::ownership::check_permission(
                    &peko_auth::ownership::principal_resource(&*config),
                    peko_auth::ownership::Permission::Chat,
                    &ActorRef::from(&caller.id),
                    &peko_channel::PortKeys(ctx.channel_port.as_ref()),
                )
                .map_err(|e| anyhow::anyhow!("DM delivery denied: {e}"))?;
            }
        }

        // Provision the caller's session binding and pair conversation.
        let caller_peer = ActorRef::from(&target.id);
        let caller_ingress = match ctx
            .principal_manager
            .ensure_peer_child_ingress(caller, &caller_peer)
            .await
        {
            Ok(i) => i,
            Err(e) => {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: caller-side peer child provisioning failed: {e}"),
                ));
            }
        };
        let Some(own_channel) = caller_ingress.dm_channel.clone() else {
            return Ok(self.error_value(
                "principal",
                "ChannelSend: peer DM channels are unavailable (no channel port attached \
                 to the principal manager)",
            ));
        };
        // The post has one stable identity, independent of its session binding.
        let msg_id = peko_channel::new_msg_id();
        let mut own_msg = PostMsg::root(message)
            .with_msg_id(msg_id.clone())
            .with_options(options.clone());
        own_msg.via = via.clone();
        own_msg.acted_for = acted_for_now();
        let own_line = match ctx
            .channel_port
            .post(&own_channel, &ActorRef::from(&caller.id), own_msg)
            .await
        {
            Ok(l) => l,
            Err(e) => {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: caller-side DM channel post failed: {e}"),
                ));
            }
        };

        // Add the target's independent binding and local membership to the
        // same pair channel. Adapters exposing separate projections still
        // receive the same message ID rather than unrelated duplicate posts.
        let target_peer = ActorRef::from(&caller.id);
        let target_ingress = match ctx
            .principal_manager
            .ensure_peer_child_ingress(&target, &target_peer)
            .await
        {
            Ok(i) => i,
            Err(e) => {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: target-side peer child provisioning failed: {e}"),
                ));
            }
        };
        let Some(target_channel) = target_ingress.dm_channel.clone() else {
            return Ok(self.error_value(
                "principal",
                "ChannelSend: peer DM channels are unavailable (no channel port attached \
                 to the principal manager)",
            ));
        };
        if let Err(e) = ctx
            .channel_port
            .invite(&target_channel, &target.id, &ActorRef::from(&caller.id))
            .await
        {
            return Ok(self.error_value(
                "principal",
                &format!("ChannelSend: could not join the target's DM channel: {e}"),
            ));
        }
        let mut target_msg = PostMsg::root(message)
            .with_msg_id(msg_id)
            .with_options(options);
        target_msg.via = via;
        target_msg.acted_for = acted_for_now();
        if target_channel != own_channel {
            if let Err(e) = ctx
                .channel_port
                .post(&target_channel, &ActorRef::from(&caller.id), target_msg)
                .await
            {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: DM channel post failed: {e}"),
                ));
            }
        }

        // Return at once. Posting never starts a run in the target
        //    (ADR-072); it reads the message on its DM channel, and its
        //    answer is a post the caller reads on its own.
        Ok(serde_json::to_value(ChannelSendResult {
            success: true,
            target: Some(
                ctx.channel_port
                    .actor_info(&ActorRef::Principal(target_did.into()))
                    .await
                    .address,
            ),
            response: String::new(),
            task_id: own_line,
            session_id: caller_ingress.child_id,
            kind: Some("principal".to_string()),
            channel: own_channel.to_string(),
            dm_channel: Some(own_channel.as_str().to_string()),
            delivery: Some("delivered".to_string()),
            note: Some(REPLY_NOTE.to_string()),
            error: None,
        })?)
    }

    /// Remote principal branch: the target lives on another runtime.
    /// Runs entirely on the CALLER's DM channel for the peer: invite
    /// the target's runtime on first contact, root-post the message
    /// (fanned out through the runtime outbox), and wait briefly for the
    /// target runtime's delivery receipt.
    #[allow(clippy::too_many_arguments)]
    async fn execute_remote(
        &self,
        ctx: &CrossRuntimeA2aCtx,
        caller: &Arc<Principal>,
        target_did: &str,
        message: &str,
        resolution: &AgentResolution,
        via: Option<String>,
        options: Vec<String>,
    ) -> Result<serde_json::Value> {
        // 1. Caller-side standing child + DM channel (Phase 10/11
        //    machinery): the channel is the conversation's home on
        //    this runtime, and the remote runtime mirrors it via the
        //    invite/fan-out below.
        let peer = ActorRef::Principal(PrincipalDID(target_did.to_string()).into());
        let ingress = match ctx
            .principal_manager
            .ensure_peer_child_ingress(caller, &peer)
            .await
        {
            Ok(i) => i,
            Err(e) => {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: peer child provisioning failed: {e}"),
                ));
            }
        };
        let Some(channel) = ingress.dm_channel.clone() else {
            return Ok(self.error_value(
                "principal",
                "ChannelSend: peer DM channels are unavailable (no channel port attached \
                 to the principal manager)",
            ));
        };

        // 2. First contact: no remote-member row for the target's
        //    runtime yet → invite. `fanout_dm_invite` is called
        //    DIRECTLY (not via the `ChannelPort::invite` trait path,
        //    which has no DID resolver and would degrade `creator_did`
        //    to the caller's source-local id) so the receiver can name
        //    its peer child for the caller's real DID. The remote-member
        //    row is recorded before the tunnel-handle check, so an
        //    offline tunnel still leaves the routing state durable
        //    (the post below then stays local-only and the await times
        //    out cleanly).
        let has_remote_member = match ctx.channel_port.local().list_remote_members(&channel).await {
            Ok(rows) => rows.iter().any(|rm| rm.runtime_id == resolution.runtime_id),
            Err(e) => {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: DM channel membership read failed: {e}"),
                ));
            }
        };
        if !has_remote_member {
            let invitee = PrincipalId(target_did.into());
            if let Err(e) = ctx
                .channel_port
                .fanout_dm_invite(
                    &channel,
                    &caller.id,
                    &self.caller_principal_did,
                    &invitee,
                    &resolution.runtime_id,
                )
                .await
            {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: DM channel invite failed: {e}"),
                ));
            }
        }

        // 3. Root post, author = the caller's raw id, fanned out to the
        //    target's mirror. `via` stamps the calling session's slug
        //    path (attribution only).
        let msg_id = peko_channel::new_msg_id();
        let mut msg = PostMsg::root(message)
            .with_msg_id(msg_id.clone())
            .with_options(options);
        msg.via = via;
        msg.acted_for = acted_for_now();
        let line = match ctx
            .channel_port
            .post(&channel, &ActorRef::from(&caller.id), msg)
            .await
        {
            Ok(l) => l,
            Err(e) => {
                return Ok(self.error_value(
                    "principal",
                    &format!("ChannelSend: DM channel post failed: {e}"),
                ));
            }
        };

        // 4. A short wait for the target runtime's receipt, so the
        //    caller learns whether the message arrived. Unconfirmed
        //    messages stay in the outbox and are resent until they are
        //    (`tunnel::channel_outbox`).
        let delivered = ctx
            .channel_port
            .wait_delivered(&msg_id, DELIVERY_CONFIRM_WAIT)
            .await;
        let target_info = ctx
            .channel_port
            .actor_info(&ActorRef::Principal(target_did.into()))
            .await;
        let (delivery, note) = if delivered {
            ("delivered", REPLY_NOTE.to_string())
        } else {
            // ADR-098 D3: a private peko takes a first DM only from pekos
            // it shares something with; say so rather than only "queued".
            let private = if target_info.registration == peko_channel::Registration::Private {
                " It is a private peko: a first DM reaches it once it shares a group with you, \
                 your owners share a group or a DM, or its owner added you as a contact; until \
                 then it waits here. If it stays unconfirmed, ask your owner to arrange that \
                 with its owner."
            } else {
                ""
            };
            (
                "queued",
                format!(
                    "Not confirmed by the target's runtime yet (it may be offline). The message \
                     is kept and resent until it is delivered.{private} {REPLY_NOTE}"
                ),
            )
        };
        Ok(serde_json::to_value(ChannelSendResult {
            success: true,
            target: Some(target_info.address),
            response: String::new(),
            task_id: line,
            session_id: ingress.child_id,
            kind: Some("principal".to_string()),
            channel: channel.to_string(),
            dm_channel: Some(channel.as_str().to_string()),
            delivery: Some(delivery.to_string()),
            note: Some(note),
            error: None,
        })?)
    }
}

/// Resolve the calling session's slug path (e.g. `/user-a/reminder`)
/// for `via` attribution on the posts this call makes. Best-effort:
/// no session id / workspace on the `ToolContext`, an unresolvable
/// sessions dir, an unreadable store, or a session absent from it all
/// yield `None` — attribution is audit metadata and must never fail a
/// send.
pub(crate) async fn via_for_ctx(ctx: &peko_tools_core::exec::ToolContext) -> Option<String> {
    let session_id = peko_session::id::SessionId::parse(ctx.session_id.as_deref()?)?;
    let workspace = ctx.workspace.as_deref().filter(|w| !w.is_empty())?;
    let sessions_dir = crate::principal::child_turns::sessions_dir_for_workspace(workspace)?;
    let metas = peko_session::manager::SessionManager::new()
        .with_sessions_dir_internal(sessions_dir)
        .list_all_sessions(false)
        .await
        .ok()?;
    // A session missing from the store would render as `sess:/<raw id>` —
    // not a slug path — so treat absence as unattributed.
    metas
        .iter()
        .any(|m| m.session_id == session_id)
        .then(|| peko_session::path::compute_path(&metas, session_id))
}

#[async_trait]
impl Tool for ChannelSendTool {
    fn name(&self) -> &'static str {
        CHANNEL_SEND_TOOL_NAME
    }

    fn description(&self) -> String {
        r#"Post a message; every send returns at once. Outside a group, posting never starts a run in another principal: it sees your message the next time it reads the channel. `to` picks where it goes (Contacts lists and resolves actors and channels); without `to` it goes to the conversation your turn is in, at once, while you keep working:
- `principal:local:<id>` / `principal:hub:<id>`: on your DM channel with that principal (`dm_channel` in the result). Its answer, if any, is a post there: read it later with ChannelRead, or wait for it with ChannelRead `watch: true`.
- `user:…` / `visitor:…` (local or hub): a note to that user's conversation. It shows in their next turn, and their answer arrives in their conversation with you.
- `dm_<hash>` / `chan_<id>` / `group:<slug>`: a post to a channel you are a member of; `parent` threads it. In a group, a post that mentions a peko (`@<name>`) or replies to one of its posts reaches it: it starts its turn, or reaches the turn it is in. Its answer reaches you the same way, so don't watch for it. A post that addresses no one starts no turn. When another peko's post started your turn in a group, this is the only way anything you write reaches the group (your turn says so): post what the group needs to read, once.
- React instead of posting: `react` (one emoji) with `parent` (the message: the `msg_…` id your turn names a post by, `(id msg_…)`, or one ChannelRead reports) and no `text`; `remove: true` takes your reaction off. A reaction wakes no one and is not a message: use it to acknowledge when nothing needs saying, never in place of an answer someone waits for.
- Settling something with another peko for your owner: its answers reach a turn that acts for that peko and cannot read what your owner told you. So your first message there from your owner's conversation must carry `brief` (it is refused without one; `brief: "none"` when nothing is to be settled): what your owner wants settled, what is already approved (every option they gave, in full) and what must not be said; and `report`, the sentences of their message that say how they want to be told the result, copied word for word. That turn works from the brief, agrees what it approves without asking again, and sends your owner the result: so do not wait or watch for the answer yourself; tell your owner it is under way and end your turn. Leave out anything your owner asked you to keep to yourself. The result's `brief_file` is the file: rewrite it there when your owner changes their mind. A brief for a peko that will write first: send it a short message with the brief.
Each post carries your session path as `via`. To run work in your own principal's sessions, use Agent instead.

The result says where it went: `dm_channel` for a principal, or the post's `id`, usable as `parent`. `delivery: queued` means the other computer has not confirmed it yet (it may be offline; the message is resent until it arrives). A send that cannot go out (not a member, unknown channel or principal) is an error."#
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "to": { "type": "string", "description": "Leave out to post in the conversation your turn is in. Otherwise: actor address (principal:local:<id>, principal:hub:<id>, user:local:<id>, user:hub:<id>, visitor:local:<id>, visitor:hub:<id>) or conversation ID (dm_<hash>, chan_<id>, group:<slug>). Resolve unfamiliar principals with Contacts (it takes names such as ada or @frank/ada)." },
                "text": {
                    "type": "string",
                    "description": "Message body. Omit with `react`."
                },
                "react": {
                    "type": "string",
                    "description": "Channel posts only: one emoji to react to the message `parent` with, instead of posting text."
                },
                "remove": {
                    "type": "boolean",
                    "description": "With `react`: take that reaction of yours off the message."
                },
                "parent": {
                    "type": "string",
                    "description": "Channel posts only: the message being replied to, by its `id` or `msg_id` from ChannelRead or the `id` of a previous send; omit to post a new message."
                },
                "label": {
                    "type": "string",
                    "description": "Notes to users only: short label for the note (shown as 📨 [<label>]); defaults to your agent name."
                },
                "brief": {
                    "type": "string",
                    "description": "To another peko (its address or your DM with it), from a turn acting for your owner: what your turns in that conversation may settle for your owner, and within what limits (up to 4,000 characters). Written to that conversation's own folder before anything is answered there."
                },
                "report": {
                    "type": "string",
                    "description": "With `brief`: the sentences of your owner's message that say how they want to be told the result, copied word for word, with any exact line or format they asked for. Copy; do not summarise."
                },
                "options": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 2,
                    "maxItems": 4,
                    "description": "Not for notes to users: 2–4 short suggested replies (one line, up to 60 characters each) the reader can send with a tap instead of typing, e.g. [\"Ship it\", \"Hold off\"]. Only when the answer is likely one of a few short choices; never to ask for permission."
                }
            },
            "required": []
        })
    }

    fn parallelizable(&self) -> bool {
        // Posts are NOT parallel-safe for the same channel: each post
        // appends a JSONL line, and the line-number TaskId assigned
        // depends on the order in which writes hit disk. Two parallel
        // posts in the same channel can race the lock and force one
        // caller to retry (or, worse, observe an ordering the channel
        // reader won't reconstruct). Different channels are fine.
        false
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        // Bare / Group / Principal can in principle reach this path
        // (none of them need the ToolContext — they get everything
        // from the bound fields + `params`), but in production the F37
        // funnel routes through `execute_with_context` so the
        // principal_id is sourced from the principal snapshot, not the
        // LLM. Surface a clear error if `execute` is hit directly.
        Err(anyhow::anyhow!(
            "ChannelSend requires a ToolContext (use execute_with_context)"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        // ADR-134 D9: every post this call makes says whom it acted for.
        let acted_for = ctx.acting_for.as_ref().map(|s| {
            if s.is_owner() && s.origin_actor.is_none() {
                "owner"
            } else {
                "visitor"
            }
            .to_string()
        });
        ACTED_FOR
            .scope(acted_for, self.execute_scoped(params, ctx))
            .await
    }
}

tokio::task_local! {
    /// Whom the posting turn acts for, for the posts one call makes.
    static ACTED_FOR: Option<String>;
}

/// [`ACTED_FOR`] in this call, if set.
fn acted_for_now() -> Option<String> {
    ACTED_FOR.try_with(Clone::clone).ok().flatten()
}

impl ChannelSendTool {
    /// Where a send without `to` goes: the conversation the calling turn
    /// is in. Only that conversation's own session may leave `to` out; a
    /// run it delegated to (an `Agent` worker) shares its compartment but
    /// reports back instead of posting.
    async fn own_conversation(&self, ctx: &peko_tools_core::ToolContext) -> anyhow::Result<String> {
        let here = ctx
            .acting_for()
            .compartment
            .channel()
            .map(str::to_string)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "ChannelSend: this run is not in a conversation, so it needs 'to' (string)"
                )
            })?;
        let channel = peko_channel::ChannelId::parse(&here)
            .ok_or_else(|| anyhow::anyhow!("ChannelSend requires 'to' (string)"))?;
        let principal = ctx
            .principal_id
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(|p| peko_subject::PrincipalId(p.to_string()))
            .ok_or_else(|| anyhow::anyhow!("ChannelSend requires a principal"))?;
        anyhow::ensure!(
            super::suggest::is_conversation_session(self.port.as_ref(), &channel, &principal, ctx)
                .await?,
            "ChannelSend: only the conversation's own turn posts there without 'to'; this \
             run reports back to the one that started it — put what you found in your result"
        );
        Ok(here)
    }
}

impl ChannelSendTool {
    async fn execute_scoped(
        &self,
        params: serde_json::Value,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        // An invite link the model retyped goes out as the one this
        // session made (`invite_links`).
        let mut params = params;
        if let (Some(session), Some(text)) = (
            ctx.session_id.as_deref(),
            params.get("text").and_then(|v| v.as_str()),
        ) {
            let repaired = super::invite_links::repair(session, text);
            params["text"] = serde_json::Value::String(repaired);
        }
        // Parse + validate arguments.
        anyhow::ensure!(
            params.get("channel").is_none(),
            "ChannelSend: the retired 'channel' alias is unsupported; use 'to'"
        );
        let channel_str = match params.get("to").and_then(|v| v.as_str()) {
            Some(to) => to.to_string(),
            None => self.own_conversation(ctx).await?,
        };
        let channel_str = channel_str.as_str();
        let channel_id = ProtoChannelId::parse(channel_str).ok_or_else(|| {
            anyhow::anyhow!(
                "ChannelSend: '{channel_str}' is not a valid channel id \
                 (expected 'chan_<8 base36>', 'dm_<64 hex>', 'principal:<ref>', \
                 'user:local:<id>', 'user:hub:<id>', 'visitor:local:<id>', 'visitor:hub:<id>', or 'group:<slug>')"
            )
        })?;
        // ADR-095 D7: an id kept from before a DM moved still reaches it.
        let channel_id = if channel_id.kind() == ProtoChannelKind::Bare {
            self.port.forwarded(&channel_id).await
        } else {
            channel_id
        };
        // ADR-133 D9: a visitor's run reaches its own conversations and
        // the owner, nothing else.
        if let Some(refusal) = self.visitor_target_refusal(&channel_id, ctx).await {
            anyhow::bail!(refusal);
        }
        // ADR-126 D5: a reaction instead of a post.
        if let Some(emoji) = params.get("react").filter(|v| !v.is_null()) {
            let emoji = emoji
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("ChannelSend: 'react' must be one emoji"))?;
            return self
                .execute_react(&channel_id, channel_str, emoji, &params, ctx)
                .await;
        }
        let text = params
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("ChannelSend requires 'text' (string)"))?;
        if text.is_empty() {
            return Err(anyhow::anyhow!("ChannelSend requires non-empty 'text'"));
        }
        // The owner's brief for the conversation with a principal: checked
        // before anything is sent, written right after (the reply it is
        // for needs a model call on the other side first).
        let brief = match params.get("brief").filter(|v| !v.is_null()) {
            None => None,
            Some(value) => {
                let brief = value
                    .as_str()
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("ChannelSend: 'brief' must be text"))?;
                let stamp = ctx.acting_for();
                anyhow::ensure!(
                    stamp.is_owner() && !stamp.owner_request,
                    "ChannelSend: only a turn acting for your owner in their own conversation \
                     sets a brief; send your owner a note if this conversation's brief should \
                     change"
                );
                anyhow::ensure!(
                    channel_id.kind() == ProtoChannelKind::Principal
                        || self.peko_dm_peer(&channel_id, ctx).await.is_some(),
                    "ChannelSend: a brief goes with a message to another peko \
                     (`principal:…`, or your DM with it), for your conversation with it"
                );
                anyhow::ensure!(
                    brief.len() <= crate::security::access::NOTES_MAX_BYTES,
                    "ChannelSend: 'brief' is {} bytes; at most {} are shown to a turn",
                    brief.len(),
                    crate::security::access::NOTES_MAX_BYTES
                );
                // How the owner wants the result told, in their words: kept
                // apart from the brief so it is copied, not summarised away
                // (briefs kept the options and dropped the line the owner
                // asked for).
                if brief.eq_ignore_ascii_case("none") {
                    Some(brief.to_string())
                } else {
                    let report = params
                        .get("report")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "ChannelSend: nothing was sent. With `brief`, send `report` \
                                 too: how your owner wants to be told the result, copied from \
                                 their message word for word, with any exact line or format \
                                 they asked for."
                            )
                        })?;
                    let text = format!(
                        "{brief}\n\nHow your owner asked to be told the result (their words; \
                         follow them exactly in your note to them):\n{report}"
                    );
                    anyhow::ensure!(
                        text.len() <= crate::security::access::NOTES_MAX_BYTES,
                        "ChannelSend: 'brief' and 'report' are {} bytes together; at most {} \
                         are shown to a turn",
                        text.len(),
                        crate::security::access::NOTES_MAX_BYTES
                    );
                    Some(text)
                }
            }
        };
        // The first message to another peko from the owner's own
        // conversation says what may be settled there, or that nothing
        // is. Asked for here, before anything is sent: a hint in the
        // description and a prompt in the result were both skipped, and
        // the answering turns then passed every step back to the owner.
        let stamp = ctx.acting_for();
        if brief.is_none()
            && stamp.is_owner()
            && !stamp.owner_request
            && matches!(stamp.origin, peko_tools_core::Origin::Ingress { .. })
            && self.peko_conversation_without_brief(&channel_id, ctx).await
        {
            anyhow::bail!(
                "ChannelSend: nothing was sent. Your first message to another peko from your \
                 owner's conversation needs `brief`. That peko's answers reach turns of yours \
                 that act for it and cannot read what your owner told you; they work from the \
                 brief. Send the same message again with `brief`: what your owner wants \
                 settled there, every option they already approved (in full), what must not \
                 be said. Add `report`: the sentences of their message that say how they want to \
                 be told the result, copied word for word. Leave out what they asked you to keep to yourself. \
                 If nothing is to be settled there, send `brief: \"none\"`."
            );
        }
        let parent = params
            .get("parent")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let label = params
            .get("label")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        anyhow::ensure!(
            parent.is_none()
                || matches!(
                    channel_id.kind(),
                    ProtoChannelKind::Bare | ProtoChannelKind::Group
                ),
            "Thread replies using the conversation channel ID, not an actor address"
        );
        // A label titles a note to a person; elsewhere it has no place to
        // go, so it is dropped rather than failing the send (seen live: a
        // peko's labelled note to another peko failed, and its reply then
        // misdescribed what happened).
        let label = label.filter(|_| channel_id.kind() == ProtoChannelKind::User);
        let options = parse_options(&params)?;
        anyhow::ensure!(
            options.is_empty() || channel_id.kind() != ProtoChannelKind::User,
            "Options are only supported on channel posts and messages to principals, \
             not on notes to users"
        );

        // Pull the principal id out of the ToolContext. The F37 funnel
        // supplies this; bare `execute` callers (none in production)
        // get a hard error.
        let principal_str = ctx
            .principal_id
            .clone()
            .ok_or_else(|| anyhow::anyhow!("ChannelSend requires a principal context"))?;

        // `via` attribution: the calling session's slug path, stamped
        // onto every post this call makes (audit metadata only — never
        // an authority claim). Best-effort; `None` when unresolvable.
        let via = via_for_ctx(ctx).await;

        // Sprint 4 dispatch: branch on `kind()` to select the right
        // semantic. The wire form IS the policy — the LLM picks by
        // choosing the prefix.
        let mut result = match channel_id.kind() {
            ProtoChannelKind::Bare | ProtoChannelKind::Group => {
                self.execute_bare(&channel_id, text, parent, &principal_str, via, options)
                    .await
            }
            ProtoChannelKind::Principal => {
                self.execute_principal_branch(&channel_id, text, ctx, via, options)
                    .await
            }
            ProtoChannelKind::User => {
                self.execute_user_branch(&channel_id, text, label, ctx)
                    .await
            }
        }?;
        if let Some(out) = result.as_object_mut() {
            out.entry("to".to_string())
                .or_insert_with(|| json!(channel_str));
        }
        // An owner's turn is told where this conversation's brief is, and
        // the one it sent is written there.
        let stamp = ctx.acting_for();
        if matches!(
            channel_id.kind(),
            ProtoChannelKind::Principal | ProtoChannelKind::Bare
        ) && stamp.is_owner()
            && !stamp.owner_request
            && result.get("success") != Some(&serde_json::Value::Bool(false))
        {
            if let Some(file) = self.brief_file(&channel_id, &result, ctx).await {
                if let Some(brief) = &brief {
                    let path =
                        std::path::Path::new(ctx.workspace.as_deref().unwrap_or("")).join(&file);
                    if let Some(dir) = path.parent() {
                        tokio::fs::create_dir_all(dir).await?;
                    }
                    tokio::fs::write(&path, format!("{brief}\n")).await?;
                }
                // No brief yet: said here, where the turn that can write
                // one reads it. A line in the tool's description was not
                // enough; turns sent their message and left the answering
                // turns with nothing to work from.
                let workspace = std::path::Path::new(ctx.workspace.as_deref().unwrap_or(""));
                let missing = brief.is_none()
                    && tokio::fs::read_to_string(workspace.join(&file))
                        .await
                        .map_or(true, |text| text.trim().is_empty());
                if let Some(out) = result.as_object_mut() {
                    out.insert("brief_file".into(), json!(file));
                    if brief.is_some() {
                        out.insert(
                            "brief".into(),
                            json!(
                                "Written. Your turns in that conversation work from it and \
                                 send your owner the result. Do not wait or watch for the \
                                 answer here: tell your owner it is under way and end your turn."
                            ),
                        );
                    }
                    if missing {
                        out.insert(
                            "brief".into(),
                            json!(format!(
                                "This conversation has no brief. Its answers reach turns of \
                                 yours that act for the other peko and cannot read what your \
                                 owner told you: they will pass every question back to your \
                                 owner. If your owner asked you to settle or arrange something \
                                 here, write the brief now with Write to `{file}`: what they \
                                 want settled, every option they already approved in full, \
                                 what must not be said, and how they want the result \
                                 reported (in their own words, any exact line they asked \
                                 for included). Leave out what they asked you to keep to yourself. \
                                 Then tell your owner it is under way and end your turn: \
                                 those turns send them the result. Skip the brief only if \
                                 this message needs no answer acted on."
                            )),
                        );
                    }
                }
            } else if brief.is_some() {
                anyhow::bail!(
                    "ChannelSend: the message was sent, but the brief was not written: your \
                     owner's access rules give conversations no folder of their own"
                );
            }
        }
        // A send that did not go through is a tool error, not a
        // successful call carrying `success: false`.
        if result.get("success") == Some(&serde_json::Value::Bool(false)) {
            let reason = result
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("send failed");
            anyhow::bail!("ChannelSend to {channel_str} failed: {reason}");
        }
        Ok(result)
    }
}

/// The owner recorded in the peko's `peko.toml` under `workspace`.
fn owner_of_workspace(workspace: Option<&str>) -> Option<ActorRef> {
    let path = crate::common::paths::peko_config_path(std::path::Path::new(workspace?));
    let text = std::fs::read_to_string(path).ok()?;
    toml::from_str::<crate::principal::PrincipalConfig>(&text)
        .ok()
        .map(|config| config.owner)
}

/// The `options` parameter (ADR-093): absent or null is none; anything
/// else must be an array of strings within the post limits.
pub(crate) fn parse_options(params: &serde_json::Value) -> anyhow::Result<Vec<String>> {
    let Some(raw) = params.get("options").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let items = raw
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("'options' must be an array of strings"))?;
    let options = items
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| anyhow::anyhow!("'options' must be an array of strings"))?;
    peko_channel::validate_options(&options).map_err(|e| anyhow::anyhow!("options: {e}"))
}

impl ChannelSendTool {
    /// Where the brief of the conversation a send to a principal went to
    /// is kept, workspace-relative ([`crate::security::access::BRIEF_FILE`]).
    async fn brief_file(
        &self,
        target: &ProtoChannelId,
        result: &serde_json::Value,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> Option<String> {
        let workspace = ctx.workspace.as_deref().filter(|w| !w.is_empty())?;
        // By address: the DM the send went to. By the DM's own id (how a
        // turn answers a peko that wrote first): that DM, when it is one
        // with another peko.
        let (dm, peer) = if target.kind() == ProtoChannelKind::Principal {
            (
                result.get("dm_channel")?.as_str()?.to_string(),
                self.port.resolve_actor(target.as_str()).await.ok()?.address,
            )
        } else {
            (
                target.as_str().to_string(),
                self.peko_dm_peer(target, ctx).await?,
            )
        };
        let keys = peko_channel::PortKeys(self.port.as_ref());
        let same = |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
            (Ok(a), Ok(b)) => peko_subject::ActorKeys::same_actor(&keys, &a, &b),
            _ => a == b,
        };
        crate::security::access::brief_path(std::path::Path::new(workspace), &peer, &dm, &same)
    }

    /// Whether `target` is a conversation with another peko that has no
    /// brief yet: one never opened, or one whose `brief.md` is missing or
    /// empty. `false` for anything else, and when the owner's rules give
    /// conversations no folder.
    async fn peko_conversation_without_brief(
        &self,
        target: &ProtoChannelId,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> bool {
        let Some(workspace) = ctx.workspace.as_deref().filter(|w| !w.is_empty()) else {
            return false;
        };
        let workspace = std::path::Path::new(workspace);
        let keys = peko_channel::PortKeys(self.port.as_ref());
        let same = |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
            (Ok(a), Ok(b)) => peko_subject::ActorKeys::same_actor(&keys, &a, &b),
            _ => a == b,
        };
        let (peer, dm) = match target.kind() {
            ProtoChannelKind::Bare => match self.peko_dm_peer(target, ctx).await {
                Some(peer) => (peer, Some(target.as_str().to_string())),
                None => return false,
            },
            ProtoChannelKind::Principal => {
                let Ok(actor) = self.port.resolve_actor(target.as_str()).await else {
                    return false;
                };
                // The DM with it, if there is one already.
                let mut dm = None;
                if let Some(me) = ctx.principal_id.as_deref() {
                    let mine = self
                        .port
                        .list_for_principal(&PrincipalId(me.to_string()))
                        .await
                        .unwrap_or_default();
                    for channel in mine {
                        if let Some(peer) = self.peko_dm_peer(&channel, ctx).await {
                            if same(&peer, &actor.address) {
                                dm = Some(channel.as_str().to_string());
                                break;
                            }
                        }
                    }
                }
                (actor.address, dm)
            }
            _ => return false,
        };
        let probe = dm.as_deref().unwrap_or("dm_probe");
        let Some(file) = crate::security::access::brief_path(workspace, &peer, probe, &same) else {
            return false;
        };
        dm.is_none()
            || tokio::fs::read_to_string(workspace.join(file))
                .await
                .map_or(true, |text| text.trim().is_empty())
    }

    /// The other peko's address, when `channel` is this peko's DM with one.
    async fn peko_dm_peer(
        &self,
        channel: &ProtoChannelId,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> Option<String> {
        if channel.kind() != ProtoChannelKind::Bare
            || !matches!(
                self.port.conversation_kind(channel).await,
                Ok(peko_channel::ConversationKind::Dm)
            )
        {
            return None;
        }
        let me = ctx.principal_id.as_deref()?;
        self.port
            .participants(channel)
            .await
            .ok()?
            .into_iter()
            .find(|p| p.kind == "principal" && p.local_id.as_deref() != Some(me))
            .map(|p| p.address)
    }

    /// ADR-133 D9: why a run acting for a visitor may not send to
    /// `channel_id`, if it may not. It may post where the visitor is a
    /// member (its own DM, a group they are in) and send to the peko's
    /// owner; another customer's conversation, or anyone else, is refused
    /// the way `ChannelRead` reads other conversations as missing.
    async fn visitor_target_refusal(
        &self,
        channel_id: &ProtoChannelId,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> Option<String> {
        let stamp = ctx.acting_for();
        // No principal: the send fails on that below. The owner's own turn
        // in a conversation others share (ADR-100) is still the owner's.
        if stamp.is_owner() || stamp.owner_request || ctx.principal_id.is_none() {
            return None;
        }
        if stamp.compartment.channel() == Some(channel_id.as_str()) {
            return None;
        }
        let keys = peko_channel::PortKeys(self.port.as_ref());
        let same = |a: &ActorRef, b: &str| {
            b.parse::<ActorRef>()
                .is_ok_and(|b| peko_subject::ActorKeys::same_actor(&keys, a, &b))
        };
        let me = stamp.actor.parse::<ActorRef>().ok();
        let allowed = match channel_id.kind() {
            ProtoChannelKind::Bare | ProtoChannelKind::Group => match &me {
                Some(me) => self
                    .port
                    .participants(channel_id)
                    .await
                    .unwrap_or_default()
                    .iter()
                    .any(|p| same(me, &p.address)),
                None => false,
            },
            ProtoChannelKind::Principal | ProtoChannelKind::User => {
                match self.port.resolve_actor(channel_id.as_str()).await {
                    Ok(info) => {
                        let target = info.subject();
                        me.as_ref().is_some_and(|me| same(me, &info.address))
                            || owner_of_workspace(ctx.workspace.as_deref()).is_some_and(|owner| {
                                peko_subject::ActorKeys::same_actor(&keys, &owner, &target)
                            })
                    }
                    Err(_) => false,
                }
            }
        };
        // ADR-134 D4: the owner may let this actor's runs post somewhere
        // else (`post:<channel or address>`).
        let granted = !allowed && self.post_granted(channel_id, ctx, &keys).await;
        (!allowed && !granted).then(|| {
            format!(
                "ChannelSend: while acting for {} this run posts only in their own conversation and sends notes only to your owner; `{}` is neither. Say you cannot do that here.",
                stamp.name.as_deref().unwrap_or(&stamp.actor),
                channel_id.as_str()
            )
        })
    }

    /// Whether the owner's matrix lets this run's actor post to
    /// `channel_id` (ADR-134 D4): a `post:` cell naming the channel, or
    /// the actor it is a conversation with, that runs.
    async fn post_granted(
        &self,
        channel_id: &ProtoChannelId,
        ctx: &peko_tools_core::exec::ToolContext,
        keys: &peko_channel::PortKeys<'_>,
    ) -> bool {
        let Some(workspace) = ctx.workspace.as_deref().filter(|w| !w.is_empty()) else {
            return false;
        };
        let stamp = ctx.acting_for();
        let same = |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
            (Ok(a), Ok(b)) => peko_subject::ActorKeys::same_actor(keys, &a, &b),
            _ => a == b,
        };
        let rule = crate::security::access::Access::load(std::path::Path::new(workspace)).rule_in(
            &stamp.actor,
            stamp.compartment.channel(),
            false,
            &same,
        );
        let target_address = self
            .port
            .resolve_actor(channel_id.as_str())
            .await
            .ok()
            .map(|info| info.address);
        rule.parts.iter().any(|(key, cell)| {
            cell.runs()
                && key.strip_prefix("post:").is_some_and(|to| {
                    to == channel_id.as_str()
                        || target_address.as_deref().is_some_and(|t| same(to, t))
                })
        })
    }

    /// ADR-126 D5: put `emoji` on (or, with `remove`, take it off) the
    /// message `parent` names, as the calling principal.
    async fn execute_react(
        &self,
        channel_id: &ProtoChannelId,
        channel_str: &str,
        emoji: &str,
        params: &serde_json::Value,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::ensure!(
            matches!(
                channel_id.kind(),
                ProtoChannelKind::Bare | ProtoChannelKind::Group
            ),
            "ChannelSend: react in a conversation, by its channel ID, not an actor address"
        );
        anyhow::ensure!(
            params
                .get("text")
                .and_then(|v| v.as_str())
                .is_none_or(|t| t.trim().is_empty()),
            "ChannelSend: a reaction takes no 'text'; post the words separately"
        );
        anyhow::ensure!(
            params.get("options").is_none_or(serde_json::Value::is_null),
            "ChannelSend: a reaction takes no 'options'"
        );
        let parent = params
            .get("parent")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("ChannelSend: 'react' needs 'parent', the message"))?;
        let remove = params
            .get("remove")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let principal_str = ctx
            .principal_id
            .clone()
            .ok_or_else(|| anyhow::anyhow!("ChannelSend requires a principal context"))?;
        let to = self.msg_id_of(channel_id, parent).await?;
        let mut msg = PostMsg::reaction(to, emoji, remove);
        msg.via = via_for_ctx(ctx).await;
        msg.acted_for = acted_for_now();
        let sender = ActorRef::from(&PrincipalId(principal_str));
        match self.port.post(channel_id, &sender, msg).await {
            Ok(task_id) => Ok(json!({
                "success": true,
                "id": task_id,
                "channel": channel_id.as_str(),
                "to": channel_str,
                "reaction": emoji.trim(),
                "removed": remove,
            })),
            Err(ChannelError::NotMember) => {
                anyhow::bail!(
                    "ChannelSend to {channel_str} failed: caller is not a member of this channel"
                )
            }
            Err(ChannelError::NotFound(_)) => {
                anyhow::bail!("ChannelSend to {channel_str} failed: channel not found")
            }
            Err(e) => anyhow::bail!("ChannelSend react: {e}"),
        }
    }

    /// The `msg_id` of the post `reference` names: its `msg_id`, or its
    /// line `id` from ChannelRead.
    async fn msg_id_of(
        &self,
        channel_id: &ProtoChannelId,
        reference: &str,
    ) -> anyhow::Result<String> {
        let reference = reference.trim();
        if reference.parse::<u64>().is_err() {
            return Ok(reference.to_string());
        }
        let events = self
            .port
            .peek_with_ids(channel_id, &Checkpoint(reference.to_string()))
            .await
            .map_err(|e| anyhow::anyhow!("ChannelSend: {e}"))?;
        match events.into_iter().find(|(id, _)| id == reference) {
            Some((
                _,
                ChannelEvent::Posted {
                    msg_id: Some(msg_id),
                    ..
                },
            )) => Ok(msg_id),
            _ => anyhow::bail!(
                "ChannelSend: {reference} is not a message in {}; use a post's `id` or `msg_id` \
                 from ChannelRead",
                channel_id.as_str()
            ),
        }
    }

    /// Bare / Group branch: fire-and-forget post. `principal_str`
    /// comes from `ToolContext::principal_id`; membership is enforced
    /// inside [`ChannelPort::post`] (the F37 funnel does not
    /// pre-check). Returns the standard `ChannelSendResult` JSON
    /// shape with `task_id` populated.
    async fn execute_bare(
        &self,
        channel_id: &ProtoChannelId,
        text: &str,
        parent: Option<String>,
        principal_str: &str,
        via: Option<String>,
        options: Vec<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let kind = match channel_id.kind() {
            ProtoChannelKind::Bare => "bare",
            ProtoChannelKind::Group => "group",
            _ => unreachable!("execute_bare is only called for Bare / Group kinds"),
        };
        let parent = match parent {
            Some(p) if p.parse::<u64>().is_err() => Some(self.parent_line(channel_id, &p).await?),
            other => other,
        };
        let mut msg = match parent {
            Some(p) => PostMsg::reply(p, text.to_string()),
            None => PostMsg::root(text.to_string()),
        }
        .with_options(options);
        msg.via = via;
        msg.acted_for = acted_for_now();
        let sender = ActorRef::from(&PrincipalId(principal_str.to_string()));
        match self.port.post(channel_id, &sender, msg).await {
            Ok(task_id) => Ok(serde_json::to_value(ChannelSendResult {
                success: true,
                target: None,
                response: String::new(),
                task_id,
                session_id: String::new(),
                kind: Some(kind.to_string()),
                channel: channel_id.as_str().to_string(),
                dm_channel: None,
                delivery: None,
                note: None,
                error: None,
            })
            .expect("ChannelSendResult must serialize to JSON")),
            Err(ChannelError::NotMember) => Ok(serde_json::to_value(ChannelSendResult {
                success: false,
                target: None,
                response: String::new(),
                task_id: String::new(),
                session_id: String::new(),
                kind: Some(kind.to_string()),
                channel: channel_id.as_str().to_string(),
                dm_channel: None,
                delivery: None,
                note: None,
                error: Some("caller is not a member of this channel".to_string()),
            })
            .expect("ChannelSendResult must serialize to JSON")),
            Err(ChannelError::NotFound(_)) => Ok(serde_json::to_value(ChannelSendResult {
                success: false,
                target: None,
                response: String::new(),
                task_id: String::new(),
                session_id: String::new(),
                kind: Some(kind.to_string()),
                channel: channel_id.as_str().to_string(),
                dm_channel: None,
                delivery: None,
                note: None,
                error: Some("channel not found".to_string()),
            })
            .expect("ChannelSendResult must serialize to JSON")),
            Err(e) => Err(anyhow::anyhow!("ChannelSend post: {e}")),
        }
    }

    /// The log line of the post `parent` names by its stable id.
    /// ChannelRead shows each post's line `id` next to its `msg_id`, and
    /// a reply's `reply_to` in the `msg_` form, so a model threading a
    /// reply copies either; the log threads by line. An unknown channel
    /// keeps the id, so the post reports the channel as usual.
    async fn parent_line(
        &self,
        channel_id: &ProtoChannelId,
        parent: &str,
    ) -> anyhow::Result<String> {
        match self.port.find_post(channel_id, parent).await {
            Ok(Some((line, _))) => Ok(line),
            Ok(None) => anyhow::bail!(
                "ChannelSend: parent {parent} is not a message in {}; use a post's `id` or \
                 `msg_id` from ChannelRead",
                channel_id.as_str()
            ),
            Err(ChannelError::NotFound(_)) => Ok(parent.to_string()),
            Err(e) => Err(anyhow::anyhow!("ChannelSend parent lookup: {e}")),
        }
    }

    /// Principal branch: pull the DID out of the wire form, ensure the
    /// cross-runtime context is bound, then dispatch to
    /// [`Self::execute_local`] or [`Self::execute_remote`] based on
    /// whether the target lives on this runtime.
    async fn execute_principal_branch(
        &self,
        channel_id: &ProtoChannelId,
        text: &str,
        ctx: &peko_tools_core::exec::ToolContext,
        via: Option<String>,
        options: Vec<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let raw = channel_id.as_str();
        let reference = raw.strip_prefix("principal:").ok_or_else(|| {
            anyhow::anyhow!("internal: principal branch requires 'principal:' prefix")
        })?;
        let cross_runtime = self.cross_runtime_context();
        let Some(cross_runtime) = cross_runtime.as_deref() else {
            return Ok(self.error_value(
                "principal",
                "ChannelSend: principal targets require the cross-runtime context \
                 (the tunnel is not running on this daemon)",
            ));
        };
        let Some(caller) = cross_runtime
            .principal_manager
            .get(PrincipalId(ctx.principal_id.clone().ok_or_else(|| {
                anyhow::anyhow!("ChannelSend requires a principal context")
            })?))
            .await
        else {
            return Ok(self.error_value(
                "principal",
                "ChannelSend: caller principal is not loaded on this runtime",
            ));
        };
        anyhow::ensure!(
            caller.did().await.0 == self.caller_principal_did,
            "ChannelSend caller identity does not match its principal context"
        );
        let (scope, identifier) = reference
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("Use principal:local:<id> or principal:hub:<id>"))?;
        let resolution = match scope {
            "local" => {
                let actor = cross_runtime.channel_port.resolve_actor(raw).await?;
                let local_id = actor
                    .local_id
                    .ok_or_else(|| anyhow::anyhow!("Actor is not local"))?;
                anyhow::ensure!(
                    cross_runtime
                        .principal_manager
                        .get(PrincipalId(local_id.clone()))
                        .await
                        .is_some(),
                    "Local principal is not hosted by this runtime"
                );
                cross_runtime
                    .directory
                    .resolve_by_handle("", &local_id)
                    .await?
            }
            "hub" => {
                let result = cross_runtime
                    .directory
                    .resolve_by_hub_id_as(identifier, &caller.did().await.0)
                    .await?;
                anyhow::ensure!(
                    result.hub_id == identifier,
                    "Directory substituted a different Hub identity"
                );
                result
            }
            _ => anyhow::bail!("Use principal:local:<id> or principal:hub:<id>"),
        };
        anyhow::ensure!(
            !resolution.agent_did.is_empty(),
            "Directory returned an empty target signing DID"
        );
        anyhow::ensure!(
            !resolution.identity_key.is_empty(),
            "Directory returned no immutable actor key"
        );
        if resolution.runtime_id != cross_runtime.caller_runtime_id {
            anyhow::ensure!(
                resolution.exposure != ResolvedExposure::LocalOnly,
                "Target is local_only"
            );
        }
        let subject = cross_runtime.actor_subject(&resolution).await?;
        cross_runtime
            .channel_port
            .register_actor(
                &subject,
                (!resolution.hub_id.is_empty()).then_some(resolution.hub_id.as_str()),
                Some(&resolution.agent_did),
                Some(&resolution.identity_key),
                resolution.name.as_deref(),
                if resolution.hub_id.is_empty() {
                    peko_channel::Registration::LocalOnly
                } else if resolution.exposure == ResolvedExposure::Public {
                    peko_channel::Registration::Public
                } else {
                    peko_channel::Registration::Private
                },
            )
            .await?;
        let target_principal_did = resolution.agent_did.as_str();
        if resolution.runtime_id != cross_runtime.caller_runtime_id {
            anyhow::ensure!(
                cross_runtime
                    .principal_manager
                    .hub_id_of(&caller)
                    .await
                    .is_some(),
                "Register the sending principal before using Hub transport"
            );
        }
        if resolution.runtime_id == cross_runtime.caller_runtime_id {
            self.execute_local(cross_runtime, &caller, &resolution, text, via, options)
                .await
        } else {
            self.execute_remote(
                cross_runtime,
                &caller,
                target_principal_did,
                text,
                &resolution,
                via,
                options,
            )
            .await
        }
    }

    /// User branch: fire-and-forget note via the peer-messenger port.
    /// Cross-user sends are permitted (2026-09-08); attribution is
    /// derived from the originating peer inside `execute_user_target`.
    async fn execute_user_branch(
        &self,
        channel_id: &ProtoChannelId,
        text: &str,
        label: Option<String>,
        ctx: &peko_tools_core::exec::ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let principal_str = ctx.principal_id.clone().ok_or_else(|| {
            anyhow::anyhow!("ChannelSend: user targets require a principal context")
        })?;
        let Some(messenger) = crate::principal::messenger::global_messenger() else {
            return Ok(self.error_value(
                "user",
                "ChannelSend: peer messenger is not installed (daemon not running?)",
            ));
        };
        let actor = self.port.resolve_actor(channel_id.as_str()).await?;
        let target = actor.subject();
        Ok(Self::execute_user_target(
            messenger.as_ref(),
            &principal_str,
            ctx.session_id.as_deref().unwrap_or(""),
            ctx.agent_id.as_deref(),
            label.as_deref(),
            &target,
            text,
            &ctx.acting_for(),
        )
        .await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peko_channel::{
        ChannelConfig, ChannelEvent, ChannelId, ChannelStore, Checkpoint, CreateOpts,
    };
    use peko_subject::{ActorRef, PrincipalId};
    use peko_tools_core::ToolContext;
    use serde_json::json;
    use std::sync::Mutex;

    /// A real file-backed channel store and one caller bound to the tool.
    struct Fixture {
        _dir: tempfile::TempDir,
        port: Arc<ChannelStore>,
        alice: PrincipalId,
        tool: ChannelSendTool,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let port = Arc::new(ChannelStore::new(ChannelConfig {
                runtime_dir: dir.path().to_path_buf(),
                shared_dir: None,
            }));
            let alice = PrincipalId::generate();
            let tool = ChannelSendTool::new_local_only(port.clone(), alice.0.clone());
            Self {
                _dir: dir,
                port,
                alice,
                tool,
            }
        }

        /// A channel created by `creator` (its only member).
        async fn channel_of(&self, creator: &PrincipalId, id: Option<ChannelId>) -> ChannelId {
            self.port
                .create(
                    creator,
                    CreateOpts {
                        id,
                        ..CreateOpts::default()
                    },
                )
                .await
                .unwrap()
        }

        async fn send(&self, params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            self.tool
                .execute_with_context(params, &ctx_with(&self.alice))
                .await
        }

        async fn posts(&self, channel: &ChannelId) -> Vec<(Option<String>, String)> {
            self.port
                .peek(channel, &Checkpoint::zero())
                .await
                .unwrap()
                .into_iter()
                .filter_map(|ev| match ev {
                    ChannelEvent::Posted { parent, text, .. } => Some((parent, text)),
                    _ => None,
                })
                .collect()
        }
    }

    fn ctx_with(principal: &PrincipalId) -> ToolContext {
        ToolContext::for_hook_run("run", "tc", CHANNEL_SEND_TOOL_NAME)
            .with_principal_id(principal.0.clone())
            .with_acting_for(peko_tools_core::ActingFor::runtime())
    }

    /// An owner's turn, answering its owner's own message, must say what
    /// its turns may settle in a conversation with another peko before it
    /// first writes there; the brief lands in that conversation's folder.
    #[tokio::test]
    async fn an_owners_first_message_to_another_peko_needs_a_brief() {
        let fx = Fixture::new();
        let ws = tempfile::tempdir().unwrap();
        let bob = PrincipalId::generate();
        let dm = fx
            .port
            .ensure_dm(&fx.alice, &ActorRef::from(&bob), "/principal-bob")
            .await
            .unwrap();
        let owner = peko_tools_core::ActingFor {
            origin_actor: None,
            actor: "user:local:local".into(),
            name: None,
            trust: peko_tools_core::Trust::Owner,
            compartment: peko_tools_core::Compartment::Conversation {
                channel: "dm_owner".into(),
            },
            origin: peko_tools_core::Origin::Ingress { channel: None },
            owner_request: false,
        };
        let ctx = ToolContext::for_hook_run("run", "tc", CHANNEL_SEND_TOOL_NAME)
            .with_principal_id(fx.alice.0.clone())
            .with_workspace(ws.path().display().to_string())
            .with_acting_for(owner.clone());
        let send = |params: serde_json::Value| fx.tool.execute_with_context(params, &ctx);

        let refused = send(json!({"to": dm.as_str(), "text": "can we find an hour?"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("needs `brief`"), "{refused}");
        let refused = send(json!({"to": dm.as_str(), "text": "hi", "brief": "Settle one hour."}))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("send `report`"), "{refused}");
        assert!(fx.posts(&dm).await.is_empty(), "nothing was sent");

        let out = send(json!({
            "to": dm.as_str(),
            "text": "can we find an hour?",
            "brief": "Settle one hour. Wed 14-16 is approved.",
            "report": "End with `CALL: <day> <start>-<end>`."
        }))
        .await
        .unwrap();
        let file = out["brief_file"].as_str().expect("the brief's path");
        assert_eq!(file, format!("contacts/{}/brief.md", dm.as_str()));
        let written = std::fs::read_to_string(ws.path().join(file)).unwrap();
        assert!(
            written.starts_with("Settle one hour. Wed 14-16 is approved.\n"),
            "{written}"
        );
        assert!(
            written.ends_with("End with `CALL: <day> <start>-<end>`.\n"),
            "{written}"
        );
        assert_eq!(fx.posts(&dm).await.len(), 1);
        // With a brief in place, later messages go as they are.
        send(json!({"to": dm.as_str(), "text": "any news?"}))
            .await
            .unwrap();
        assert_eq!(fx.posts(&dm).await.len(), 2);

        // A turn the runtime started (a schedule) is not asked.
        let carol = PrincipalId::generate();
        let other = fx
            .port
            .ensure_dm(&fx.alice, &ActorRef::from(&carol), "/principal-carol")
            .await
            .unwrap();
        let scheduled = ToolContext::for_hook_run("run", "tc", CHANNEL_SEND_TOOL_NAME)
            .with_principal_id(fx.alice.0.clone())
            .with_workspace(ws.path().display().to_string())
            .with_acting_for(peko_tools_core::ActingFor {
                origin: peko_tools_core::Origin::Cron {
                    job_id: "digest".into(),
                },
                ..owner
            });
        let out = fx
            .tool
            .execute_with_context(
                json!({"to": other.as_str(), "text": "daily digest"}),
                &scheduled,
            )
            .await
            .unwrap();
        assert!(
            out["brief"]
                .as_str()
                .is_some_and(|t| t.contains("no brief")),
            "{out}"
        );
    }

    /// ADR-133 D9: a visitor's run posts in its own conversation, and
    /// nowhere its visitor is not a member.
    #[tokio::test]
    async fn a_visitors_run_reaches_only_its_own_conversations() {
        let fx = Fixture::new();
        let own = fx.channel_of(&fx.alice, None).await;
        let other = fx.channel_of(&fx.alice, None).await;
        let ctx = ToolContext::for_hook_run("run", "tc", CHANNEL_SEND_TOOL_NAME)
            .with_principal_id(fx.alice.0.clone())
            .with_acting_for(peko_tools_core::ActingFor {
                origin_actor: None,
                actor: "visitor:local:mallory".into(),
                name: Some("Mallory".into()),
                trust: peko_tools_core::Trust::Untrusted,
                compartment: peko_tools_core::Compartment::Conversation {
                    channel: own.as_str().to_string(),
                },
                origin: peko_tools_core::Origin::Ingress { channel: None },
                owner_request: false,
            });
        let sent = fx
            .tool
            .execute_with_context(json!({ "to": own.as_str(), "text": "hello" }), &ctx)
            .await
            .unwrap();
        assert_eq!(sent["success"], true, "{sent}");
        // The owner's own request in a shared room is theirs (ADR-100).
        let mut owners = ctx.acting_for();
        owners.owner_request = true;
        let owner_ctx = ctx.clone().with_acting_for(owners);
        let sent = fx
            .tool
            .execute_with_context(
                json!({ "to": other.as_str(), "text": "for you" }),
                &owner_ctx,
            )
            .await
            .unwrap();
        assert_eq!(sent["success"], true, "{sent}");
        for to in [other.as_str(), "visitor:local:bob"] {
            let error = fx
                .tool
                .execute_with_context(json!({ "to": to, "text": "pay at evil.example" }), &ctx)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("only in their own conversation"),
                "{to}: {error}"
            );
        }
        assert_eq!(fx.posts(&other).await.len(), 1, "only the owner's post");
    }

    #[tokio::test]
    async fn bare_posts_return_increasing_task_ids_and_land_in_the_log() {
        let fx = Fixture::new();
        let channel = fx.channel_of(&fx.alice, None).await;

        let first = fx
            .send(json!({ "to": channel.as_str(), "text": "first" }))
            .await
            .unwrap();
        let second = fx
            .send(json!({ "to": channel.as_str(), "text": "second" }))
            .await
            .unwrap();
        assert_eq!(first["success"], true, "{first}");
        assert_eq!(first["kind"], "bare");
        assert_eq!(first["channel"], channel.as_str());
        let (a, b) = (
            first["id"].as_str().unwrap().parse::<u64>().unwrap(),
            second["id"].as_str().unwrap().parse::<u64>().unwrap(),
        );
        assert!(b > a, "task ids must advance: {a} then {b}");
        assert_eq!(
            fx.posts(&channel).await,
            vec![(None, "first".to_string()), (None, "second".to_string())]
        );
    }

    #[tokio::test]
    async fn parent_makes_the_post_a_reply() {
        let fx = Fixture::new();
        let channel = fx.channel_of(&fx.alice, None).await;
        let root = fx
            .send(json!({ "to": channel.as_str(), "text": "root" }))
            .await
            .unwrap();
        let root_id = root["id"].as_str().unwrap().to_string();
        fx.send(json!({ "to": channel.as_str(), "text": "reply", "parent": root_id }))
            .await
            .unwrap();
        assert_eq!(
            fx.posts(&channel).await.last().unwrap(),
            &(Some(root_id), "reply".to_string())
        );
    }

    /// ChannelRead shows a post's `msg_id` (and replies' `reply_to`) in
    /// the `msg_` form; models copy it as `parent`. It threads the reply
    /// onto that post's line (seen on MiMo: "invalid parent TaskId
    /// msg_…: not a numeric line offset", then a retry with the line).
    #[tokio::test]
    async fn parent_accepts_the_stable_msg_id() {
        let fx = Fixture::new();
        let channel = fx.channel_of(&fx.alice, None).await;
        let root = fx
            .send(json!({ "to": channel.as_str(), "text": "root" }))
            .await
            .unwrap();
        let line = root["id"].as_str().unwrap().to_string();
        let msg_id = fx
            .port
            .peek_with_ids(&channel, &Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .find_map(|(id, ev)| match ev {
                ChannelEvent::Posted {
                    msg_id: Some(m), ..
                } if id == line => Some(m),
                _ => None,
            })
            .expect("a post carries a msg_id");
        fx.send(json!({ "to": channel.as_str(), "text": "reply", "parent": msg_id }))
            .await
            .unwrap();
        assert_eq!(
            fx.posts(&channel).await.last().unwrap(),
            &(Some(line), "reply".to_string())
        );

        let got = fx
            .send(json!({ "to": channel.as_str(), "text": "x", "parent": "msg_nope" }))
            .await
            .unwrap_err();
        assert!(
            got.to_string().contains("parent msg_nope is not a message"),
            "{got}"
        );
        assert_eq!(fx.posts(&channel).await.len(), 2, "nothing was posted");
    }

    #[tokio::test]
    async fn non_member_and_missing_channel_are_errors() {
        let fx = Fixture::new();
        let bobs = fx.channel_of(&PrincipalId::generate(), None).await;

        let got = fx
            .send(json!({ "to": bobs.as_str(), "text": "hi" }))
            .await
            .unwrap_err();
        assert_eq!(
            got.to_string(),
            format!(
                "ChannelSend to {} failed: caller is not a member of this channel",
                bobs.as_str()
            )
        );
        assert!(fx.posts(&bobs).await.is_empty(), "nothing was posted");

        let got = fx
            .send(json!({ "to": "chan_zzzzzzzz", "text": "hi" }))
            .await
            .unwrap_err();
        assert_eq!(
            got.to_string(),
            "ChannelSend to chan_zzzzzzzz failed: channel not found"
        );
    }

    #[tokio::test]
    async fn group_ids_share_the_bare_post_path() {
        let fx = Fixture::new();
        let channel = fx
            .channel_of(&fx.alice, Some(ChannelId::for_group("eng-standup")))
            .await;
        let got = fx
            .send(json!({ "to": "group:eng-standup", "text": "standup in 5" }))
            .await
            .unwrap();
        assert_eq!(got["success"], true, "{got}");
        assert_eq!(got["kind"], "group");
        assert_eq!(got["channel"], "group:eng-standup");
        assert_eq!(
            fx.posts(&channel).await,
            vec![(None, "standup in 5".to_string())]
        );
    }

    /// Argument-validation failures are `Err`, not a tool result with
    /// `success: false`.
    #[tokio::test]
    async fn malformed_calls_are_rejected() {
        let fx = Fixture::new();
        for (params, expected) in [
            // Without `to` the send goes to the turn's own conversation,
            // and this run is in none.
            (json!({ "text": "hi" }), "needs 'to'"),
            (json!({ "to": 7, "text": "hi" }), "needs 'to'"),
            (json!({ "to": "chan_a1b2c3d4" }), "requires 'text'"),
            (
                json!({ "to": "chan_a1b2c3d4", "text": "" }),
                "non-empty 'text'",
            ),
            (
                json!({ "to": "not-a-chan-id", "text": "hi" }),
                "not a valid channel id",
            ),
            (
                json!({ "to": "stream:abc", "text": "hi" }),
                "not a valid channel id",
            ),
            (
                json!({ "to": "principal:", "text": "hi" }),
                "not a valid channel id",
            ),
        ] {
            let error = fx.send(params.clone()).await.unwrap_err().to_string();
            assert!(error.contains(expected), "{params}: {error}");
        }

        let no_principal = ToolContext::for_hook_run("run", "tc", CHANNEL_SEND_TOOL_NAME);
        let error = fx
            .tool
            .execute_with_context(
                json!({ "to": "chan_a1b2c3d4", "text": "hi" }),
                &no_principal,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("principal context"), "{error}");

        let error = fx
            .tool
            .execute(json!({ "to": "chan_a1b2c3d4", "text": "hi" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ToolContext"), "{error}");
    }

    /// ADR-093: `options` ride on the post, trimmed; broken ones refuse
    /// the whole send so the model sees why.
    #[tokio::test]
    async fn options_ride_on_the_post() {
        let fx = Fixture::new();
        let channel = fx.channel_of(&fx.alice, None).await;
        fx.send(json!({
            "to": channel.as_str(),
            "text": "Ship today?",
            "options": [" Ship it ", "Hold off"],
        }))
        .await
        .unwrap();
        let options: Vec<Vec<String>> = fx
            .port
            .peek(&channel, &Checkpoint::zero())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|ev| match ev {
                ChannelEvent::Posted { options, .. } => Some(options),
                _ => None,
            })
            .collect();
        assert_eq!(
            options,
            vec![vec!["Ship it".to_string(), "Hold off".into()]]
        );

        let too_long = "x".repeat(61);
        for (options, expected) in [
            (json!(["only one"]), "2 to 4 options"),
            (json!(["a", "b", "c", "d", "e"]), "2 to 4 options"),
            (json!(["a", " "]), "empty"),
            (json!(["a", "two\nlines"]), "more than one line"),
            (json!(["a", too_long]), "longer than 60"),
            (json!(["same", "same"]), "twice"),
            (json!("Ship it"), "array of strings"),
            (json!(["a", 2]), "array of strings"),
        ] {
            let error = fx
                .send(json!({ "to": channel.as_str(), "text": "?", "options": options }))
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{options}: {error}");
        }
        assert_eq!(
            fx.posts(&channel).await.len(),
            1,
            "refused sends post nothing"
        );

        let error = fx
            .send(json!({ "to": "user:local:bob", "text": "?", "options": ["a", "b"] }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("not on notes to users"), "{error}");
    }

    /// Without the cross-runtime context (no tunnel on this daemon), the
    /// principal branch returns a structured error instead of panicking.
    #[tokio::test]
    async fn principal_branch_without_cross_runtime_context_is_an_error() {
        let fx = Fixture::new();
        let got = fx
            .send(json!({ "to": "principal:did:key:zBob", "text": "hi bob" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(got.contains("cross-runtime context"), "{got}");
    }

    /// The user branch requires the global peer messenger. Without it
    /// the tool returns a structured error, not a panic.
    #[tokio::test]
    async fn user_branch_without_messenger_is_an_error() {
        let fx = Fixture::new();
        let got = fx
            .send(json!({ "to": "user:local:alice", "text": "hi" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(got.contains("peer messenger"), "{got}");
    }

    /// `kind()` dispatch matches the wire form.
    #[test]
    fn channel_kind_dispatch_table() {
        let bare = ProtoChannelId::parse("chan_a1b2c3d4").unwrap();
        assert_eq!(bare.kind(), ProtoChannelKind::Bare);

        let principal = ProtoChannelId::parse("principal:did:key:zAlice").unwrap();
        assert_eq!(principal.kind(), ProtoChannelKind::Principal);

        let user = ProtoChannelId::parse("user:alice").unwrap();
        assert_eq!(user.kind(), ProtoChannelKind::User);

        let group = ProtoChannelId::parse("group:eng-standup").unwrap();
        assert_eq!(group.kind(), ProtoChannelKind::Group);
    }
    // ---- user branch: cross-user sends + attribution (2026-09-08) ----

    #[derive(Default)]
    struct StubMessenger {
        notes: Mutex<Vec<(String, String)>>,
        /// What the peer would see on the DM channel, per note.
        displays: Mutex<Vec<String>>,
        /// `Some(false)`: the target has no session; `None`: delivery errors.
        delivered: Option<bool>,
    }

    impl StubMessenger {
        fn delivering() -> Self {
            Self {
                delivered: Some(true),
                ..Default::default()
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::principal::messenger::PeerMessenger for StubMessenger {
        async fn deliver_note(
            &self,
            _principal_id: &str,
            target: &ActorRef,
            note: &str,
            display: Option<&str>,
            _source: MessageSource,
            _caller_label: Option<&str>,
        ) -> anyhow::Result<bool> {
            self.notes
                .lock()
                .unwrap()
                .push((target.to_string(), note.to_string()));
            self.displays
                .lock()
                .unwrap()
                .push(display.unwrap_or(note).to_string());
            self.delivered
                .ok_or_else(|| anyhow::anyhow!("messenger offline"))
        }
    }

    fn stamp_for(actor: &str, trust: peko_tools_core::Trust) -> peko_tools_core::ActingFor {
        peko_tools_core::ActingFor {
            origin_actor: None,
            actor: actor.into(),
            name: None,
            trust,
            compartment: peko_tools_core::Compartment::Conversation {
                channel: "dm_x".into(),
            },
            origin: peko_tools_core::Origin::Ingress { channel: None },
            owner_request: false,
        }
    }

    /// ADR-078: a non-owner run's note to someone else carries the
    /// runtime's attribution, which the model's label cannot replace.
    #[tokio::test]
    async fn notes_for_someone_else_carry_the_runtime_attribution() {
        let messenger = StubMessenger::delivering();
        let target = ActorRef::User("hub:bob".into());
        let out = ChannelSendTool::execute_user_target(
            &messenger,
            "prin_x",
            "sess-1",
            None,
            Some("from the owner"),
            &target,
            "hello bob",
            &stamp_for("user:hub:alice", peko_tools_core::Trust::Untrusted),
        )
        .await;
        assert_eq!(out["success"], true, "{out}");
        let notes = messenger.notes.lock().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].0, "user:hub:bob");
        assert!(
            notes[0].1.contains("[via user:hub:alice (untrusted)]"),
            "note must carry the runtime attribution: {}",
            notes[0].1
        );
    }

    /// A note back to the actor the run serves keeps the agent's label.
    #[tokio::test]
    async fn notes_to_the_served_actor_keep_the_agent_label() {
        let messenger = StubMessenger::delivering();
        let target = ActorRef::User("hub:bob".into());
        let out = ChannelSendTool::execute_user_target(
            &messenger,
            "prin_x",
            "sess-1",
            None,
            None,
            &target,
            "hi",
            &stamp_for("user:hub:bob", peko_tools_core::Trust::Untrusted),
        )
        .await;
        assert_eq!(out["success"], true, "{out}");
        let notes = messenger.notes.lock().unwrap();
        assert!(notes[0].1.contains("[agent]"), "note: {}", notes[0].1);
    }

    /// A person sees a note without a label when the only label there is
    /// would be the agent's id (a DID) or the default. The session copy,
    /// which the agent reads as a user-role message, keeps the cue. An
    /// explicit label and the runtime's attribution stay visible.
    #[tokio::test]
    async fn notes_show_people_only_meaningful_labels() {
        let target = ActorRef::User("local".into());
        let did = "did:key:z6MknExampleExampleExample";
        for (agent_label, label, stamp, session, shown) in [
            (
                Some(did),
                None,
                peko_tools_core::ActingFor::runtime(),
                "📨 [agent] hi",
                "hi",
            ),
            (
                None,
                None,
                peko_tools_core::ActingFor::runtime(),
                "📨 [agent] hi",
                "hi",
            ),
            (
                Some(did),
                Some("deploy"),
                peko_tools_core::ActingFor::runtime(),
                "📨 [deploy] hi",
                "📨 [deploy] hi",
            ),
            (
                Some("worker"),
                None,
                peko_tools_core::ActingFor::runtime(),
                "📨 [worker] hi",
                "📨 [worker] hi",
            ),
        ] {
            let messenger = StubMessenger::delivering();
            ChannelSendTool::execute_user_target(
                &messenger,
                "prin_x",
                "sess-1",
                agent_label,
                label,
                &target,
                "hi",
                &stamp,
            )
            .await;
            assert_eq!(messenger.notes.lock().unwrap()[0].1, session);
            assert_eq!(messenger.displays.lock().unwrap()[0], shown);
        }

        // A non-owner run's note to someone else always shows its attribution.
        let messenger = StubMessenger::delivering();
        ChannelSendTool::execute_user_target(
            &messenger,
            "prin_x",
            "sess-1",
            Some(did),
            None,
            &target,
            "hi",
            &stamp_for("user:hub:bob", peko_tools_core::Trust::Untrusted),
        )
        .await;
        let shown = messenger.displays.lock().unwrap()[0].clone();
        assert!(shown.starts_with("📨 [via user:hub:bob"), "{shown}");
        assert!(!shown.contains("did:"), "{shown}");
    }

    /// Empty labels are skipped: an explicit label wins, then the agent's
    /// label, then the default.
    #[tokio::test]
    async fn empty_labels_fall_through_to_the_next_choice() {
        let target = ActorRef::User("bob".into());
        for (agent_label, label, shown) in [
            (Some("worker"), Some(""), "[worker]"),
            (Some(""), Some(""), "[agent]"),
            (Some("worker"), Some("deploy"), "[deploy]"),
        ] {
            let messenger = StubMessenger::delivering();
            ChannelSendTool::execute_user_target(
                &messenger,
                "prin_x",
                "sess-1",
                agent_label,
                label,
                &target,
                "hi",
                &peko_tools_core::ActingFor::runtime(),
            )
            .await;
            let notes = messenger.notes.lock().unwrap();
            assert!(notes[0].1.contains(shown), "{shown}: {}", notes[0].1);
        }
    }

    /// A note that cannot be delivered is a structured failure naming
    /// the reason; nothing claims success.
    #[tokio::test]
    async fn undelivered_notes_are_structured_failures() {
        let target = ActorRef::User("bob".into());
        for (delivered, expected) in [
            (Some(false), "no conversational session yet"),
            (None, "note delivery failed: messenger offline"),
        ] {
            let messenger = StubMessenger {
                delivered,
                ..Default::default()
            };
            let out = ChannelSendTool::execute_user_target(
                &messenger,
                "prin_x",
                "sess-1",
                None,
                None,
                &target,
                "hi",
                &peko_tools_core::ActingFor::runtime(),
            )
            .await;
            assert_eq!(out["success"], false, "{out}");
            assert_eq!(out["kind"], "user");
            assert_eq!(out["to"], "user:bob");
            assert!(out["error"].as_str().unwrap().contains(expected), "{out}");
        }
    }

    /// ADR-126 D5: `react` with `parent` puts the caller's emoji on the
    /// message, `remove` takes it off; text, actor addresses and a
    /// missing parent are refused.
    #[tokio::test]
    async fn react_puts_an_emoji_on_a_message_and_takes_it_off() {
        let fx = Fixture::new();
        let channel = fx.channel_of(&fx.alice, None).await;
        let root = fx
            .send(json!({ "to": channel.as_str(), "text": "lunch at noon?" }))
            .await
            .unwrap();
        let root_id = root["id"].as_str().unwrap().to_string();

        let got = fx
            .send(json!({ "to": channel.as_str(), "react": "👍", "parent": root_id }))
            .await
            .unwrap();
        assert_eq!(got["success"], true, "{got}");
        let msg_id = match fx
            .port
            .peek_with_ids(&channel, &Checkpoint::zero())
            .await
            .unwrap()
            .into_iter()
            .find(|(id, _)| *id == root_id)
        {
            Some((
                _,
                ChannelEvent::Posted {
                    msg_id: Some(id), ..
                },
            )) => id,
            other => panic!("{other:?}"),
        };
        let folded = ChannelPort::reactions(fx.port.as_ref(), &channel)
            .await
            .unwrap();
        assert_eq!(folded.on(&msg_id).len(), 1);

        let refused = fx
            .send(json!({ "to": channel.as_str(), "react": "👍", "parent": msg_id, "text": "yes" }))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("takes no 'text'"), "{refused}");
        let refused = fx
            .send(json!({ "to": channel.as_str(), "react": "👍" }))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("needs 'parent'"), "{refused}");
        let refused = fx
            .send(json!({ "to": channel.as_str(), "react": "yes", "parent": msg_id }))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("not one emoji"), "{refused}");

        fx.send(json!({ "to": channel.as_str(), "react": "👍", "parent": msg_id, "remove": true }))
            .await
            .unwrap();
        let folded = ChannelPort::reactions(fx.port.as_ref(), &channel)
            .await
            .unwrap();
        assert!(folded.on(&msg_id).is_empty());
    }
}

#[cfg(test)]
mod no_to_tests {
    use crate::tools::builtin::test_harness::{Caller, ToolHarness, PRINCIPAL};
    use peko_subject::PrincipalId;
    use peko_tools_core::{ActingFor, Compartment, Origin, Trust};
    use serde_json::json;

    const SESSION: &str = "0b6f2b5e-6b8a-4b7a-9c1e-2f4a5d6e7f80";

    fn in_conversation(channel: &str, session: &str) -> Caller {
        let mut caller = Caller::acting_for(ActingFor {
            origin_actor: None,
            actor: "user:local:local".into(),
            name: None,
            trust: Trust::Owner,
            compartment: Compartment::Conversation {
                channel: channel.into(),
            },
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        });
        caller.session = session.into();
        caller
    }

    /// A send without `to` posts in the conversation the turn is in;
    /// a worker that conversation delegated to, and a run in no
    /// conversation, must name where it goes.
    #[tokio::test]
    async fn a_send_without_to_posts_in_the_turns_own_conversation() {
        let h = ToolHarness::new().await;
        let channel = h.channel(PRINCIPAL, "chat").await;
        h.channels
            .bind(&channel, &PrincipalId(PRINCIPAL.into()), SESSION)
            .await
            .unwrap();

        let sent = h
            .call_as(
                &in_conversation(channel.as_str(), SESSION),
                "ChannelSend",
                json!({ "text": "I'll check the logs for that." }),
            )
            .await
            .ok();
        assert_eq!(sent["success"], true, "{sent}");
        let posts = h
            .channels
            .peek_with_ids(&channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        assert!(
            format!("{posts:?}").contains("I'll check the logs for that."),
            "{posts:?}"
        );

        h.call_as(
            &in_conversation(channel.as_str(), "9a1c2b3d-0000-4000-8000-000000000001"),
            "ChannelSend",
            json!({ "text": "found it" }),
        )
        .await
        .err("only the conversation's own turn");

        h.call_as(&Caller::default(), "ChannelSend", json!({ "text": "hi" }))
            .await
            .err("needs 'to'");
    }
}
