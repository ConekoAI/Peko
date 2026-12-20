//! Host port for the tunnel dispatcher (F5).
//!
//! Dependency-inversion seam: the tunnel (transport/protocol layer) must not
//! depend upward on `daemon` (the application shell). The dispatcher reaches
//! daemon services through this narrow trait; `daemon::state::AppState` is the
//! only type that implements it, and the dispatcher holds an
//! `Arc<dyn TunnelHost>`.
//!
//! The surface is exactly the operations the dispatcher needs, returned as
//! owned values so the trait is trivially object-safe. Boundary rule 9
//! (`src/tunnel/` must not import `crate::daemon`) keeps the seam from
//! regressing.

use std::sync::Arc;

use tokio::sync::RwLock;

use super::invite_token::InviteRevocationSet;
use super::TunnelChannelPort;
use super::TunnelHandle;
use crate::principal::PrincipalManager;
use peko_auth::jwt::JwtValidator;
use peko_observability::Observability;

/// Everything the host needs to bootstrap the local mirror of an
/// inbound `TunnelChannelInvite` (sprint 3 Phase 12a). Bundled as a
/// struct so the trait method stays readable; the dispatcher fills it
/// from the verified envelope.
#[derive(Debug, Clone)]
pub struct DmChannelInviteBootstrap {
    /// The channel id (`chan_<8 base36>`) the mirror is bootstrapped
    /// under.
    pub channel_id: String,
    /// The source-runtime-local creator id (display only — written
    /// into the mirror's `meta.json`).
    pub creator: String,
    /// The creator principal's stable DID. The receiver names its
    /// peer child for the creator from this (`principal:<did>`) —
    /// `creator` / `source_principal_did` are source-local ids and
    /// cannot support that.
    pub creator_did: String,
    /// Human-readable channel name snapshot.
    pub name: String,
    /// Source-keyed membership snapshot. The single row with
    /// `runtime_id: None` is the invitee row ("addressed to you")
    /// and carries the invited principal's DID — the host resolves
    /// WHICH local principal was invited from it.
    pub initial_members: Vec<peko_protocol::channel::InitialMember>,
    /// The source runtime's `did:key` (signature already verified by
    /// the dispatcher before this is called).
    pub source_runtime_id: String,
    /// The signed channel kind (ADR-082 D1). For a DM the receiver
    /// binds its mirror to its own peer child; bindings never cross
    /// runtimes.
    pub kind: peko_protocol::channel::ConversationKind,
}

/// Narrow host interface the tunnel dispatcher uses to reach daemon services.
///
/// Implemented only by `daemon::state::AppState`. Production and tests hand
/// the dispatcher an `Arc<dyn TunnelHost>`.
#[async_trait::async_trait]
pub trait TunnelHost: Send + Sync {
    /// Principal manager used to list/lookup principals for announce + receive.
    fn principal_manager(&self) -> Arc<PrincipalManager>;

    /// This runtime's DID (used to derive stable instance IDs and audit tags).
    fn runtime_did(&self) -> String;

    /// ADR-157: saved-search matches now wait in `principal`'s book. The
    /// engine brings its keepalive forward so one turn reads them.
    async fn hub_matches_arrived(&self, _principal: &peko_subject::PrincipalId) {}

    /// ADR-159: PekoHub says addressed work waits for `peko` in
    /// `community`. The engine claims it now instead of at its next check.
    async fn community_work(&self, _community: uuid::Uuid, _peko: uuid::Uuid) {}

    /// Human-readable runtime display name for announce payloads.
    fn runtime_display_name(&self) -> String;

    // B5 cleanup: `runtime_direct_endpoint` was retired — direct
    // cross-runtime transport was removed (all cross-runtime traffic
    // flows through the tunnel relay). The trait accessor and all
    // impls are deleted.

    /// JWT validator for verifying PekoHub-proxied caller identity.
    fn jwt_validator(&self) -> Option<JwtValidator>;

    /// Observability handle for emitting audit events.
    fn observability(&self) -> Arc<Observability>;

    /// Slot the dispatcher writes the live outbound tunnel handle into on
    /// every inbound message, so the `CrossRuntimeA2aCtx` always sends on the
    /// freshest handle.
    fn tunnel_handle_slot(&self) -> Arc<RwLock<Option<TunnelHandle>>>;

    /// Runtime's ed25519 verifying key, derived from the same
    /// `runtime_signing_key` that mints invite tokens (PR #11). The
    /// dispatcher verifies inbound invite-token claims against this
    /// key. Returned as a `VerifyingKey` (cheap to clone) so the
    /// trait stays object-safe.
    fn runtime_verifying_key(&self) -> ed25519_dalek::VerifyingKey;

    /// In-memory revocation set for invite tokens. The dispatcher
    /// checks this alongside signature/expiry/principal-name before
    /// allowing a token to bypass the exposure-based ACL.
    fn invite_revocation_set(&self) -> Arc<InviteRevocationSet>;

    /// ADR-058 D4: resolves the vault-backed signing key of a
    /// locally-hosted principal (the same D1 keys that author-sign D2
    /// envelopes). The dispatcher uses this to mint the `principalPop`
    /// proof-of-possession JWS on `instance_announce` for principals
    /// whose DID is a `did:key`.
    fn principal_signing_keys(&self)
        -> Arc<dyn super::cross_runtime_channel::PrincipalSigningKeys>;

    /// Cross-runtime channel port. The dispatcher's
    /// `handle_inbound_tunnel_channel_event` calls
    /// [`TunnelChannelPort::append_remote_event`] on this after
    /// verifying the envelope signature — peko-channel cross-runtime
    /// PR-B commit 2 wires this in. The `ChannelStore` underneath
    /// does the actual mirror append; `TunnelChannelPort` is just the
    /// typed port the dispatcher reaches through.
    fn tunnel_channel_port(&self) -> Arc<TunnelChannelPort>;

    /// Sprint 3 Phase 12a: bootstrap the local mirror for an inbound
    /// `TunnelChannelInvite` and give it a live subscriber. The
    /// dispatcher calls this AFTER the envelope signature verifies,
    /// in place of a bare `join_remote`.
    ///
    /// The host owns the parts the tunnel layer cannot know:
    ///
    /// - WHICH local principal was invited (the invitee row's DID →
    ///   the principal registry);
    /// - for DM invites (`kind: dm`), the receiver-local
    ///   peer child for `principal:<creator_did>` (child-only ensure
    ///   — no local-only DM channel) and the `/​<slug>` binding
    ///   derived from that child's real slug;
    /// - the post-bootstrap `ChannelBindingSupervisor::ensure_subscriber`
    ///   kickoff, so the mirror's subscriber starts immediately
    ///   (closing the Phase 10 live-hook gap).
    ///
    /// Only DMs: a group reaches this computer by its roster chain
    /// ([`Self::group_copy_from_chain`], ADR-150 §4.4). An invite whose
    /// invitee DID matches no loaded principal is logged and skipped
    /// (Ok) — invites are push-only.
    async fn dm_channel_mirror_bootstrap(
        &self,
        invite: DmChannelInviteBootstrap,
    ) -> anyhow::Result<()>;

    /// ADR-150 §4.4: a group's roster chain names pekos hosted here that
    /// are not in this computer's copy of it (there may be no copy). The
    /// port checked the chain and that a member's computer handed it
    /// over. For each peko the host decides as for any invitation (a
    /// private peko takes it only from someone it may chat with, as a
    /// contact, or as the answer to its own join request), then makes or
    /// joins the copy with its group session and subscriber; a peko that
    /// does not take it leaves with a link.
    ///
    /// # Errors
    ///
    /// The copy could not be made; the frame is not confirmed and comes
    /// again.
    async fn group_copy_from_chain(
        &self,
        copy: crate::tunnel::tunnel_channel_port::group_roster::GroupChainCopy,
    ) -> anyhow::Result<()> {
        let _ = copy;
        anyhow::bail!("this host does not keep groups")
    }

    /// ADR-090 D5: a person's root post arrived over the tunnel and was
    /// appended to `channel`. When `channel` is a DM, the host starts the
    /// turn of the peko bound there, as any ingress path would. Must not
    /// block on the turn.
    ///
    /// ADR-094: `attachments` are the post's files; those that arrived are
    /// in the channel's file store under their digest.
    ///
    /// ADR-097 D2: `model` is the model the post asks for; the turn uses
    /// it only when it acts for the peko's owner and the model is enabled
    /// here. ADR-126 D7: a reply starts a turn too; `reply_to` is the post
    /// it answers, which the turn quotes.
    async fn human_dm_post(
        &self,
        channel: peko_protocol::channel::ChannelId,
        author: peko_subject::ActorRef,
        text: String,
        attachments: Vec<peko_protocol::channel::Attachment>,
        model: Option<String>,
        reply_to: Option<String>,
    );

    /// ADR-108: a phone's message that PekoHub relayed
    /// (`TunnelDeviceRequest`, `TunnelDeviceGone`), or
    /// a `TunnelReadMark` from another of the person's runtimes. The host
    /// checks it, carries it out, and sends the signed answer itself.
    async fn device_message(&self, message: super::TunnelMessage);

    /// ADR-111: what keeps the owner's device list current and runs joins.
    /// `None` only before the daemon set it up.
    fn device_sync(&self) -> Option<Arc<super::device_sync::DeviceSync>>;

    /// ADR-137 D5: the picture named `hash` of the peko hosted here whose
    /// signing DID is `principal_did` (empty: whichever peko shows it),
    /// for `person` (`user:hub:<account>`) asking from `from_runtime`.
    /// `Err("not_found")` when no peko here shows it; `Err("refused")`
    /// when the asker may not see the peko.
    async fn peko_avatar_for(
        &self,
        principal_did: &str,
        hash: &str,
        person: &str,
        from_runtime: &str,
    ) -> Result<crate::principal::avatar::Picture, &'static str> {
        let _ = (principal_did, hash, person, from_runtime);
        Err("not_found")
    }

    /// ADR-097 D1: the models `person` (`user:hub:<account>`) may pick for
    /// the peko hosted here whose signing DID is `principal_did` — this
    /// runtime's enabled models, when `person` is the peko's owner; none
    /// otherwise (and none for a peko not hosted here).
    async fn peko_models_for_owner(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Vec<crate::tunnel::PekoModel>;

    /// ADR-154 D1: what the peko hosted here whose signing DID is
    /// `principal_did` has used this cycle, with its limits, when `person`
    /// (`user:hub:<account>`) is its owner; nothing otherwise (and nothing
    /// for a peko not hosted here).
    async fn peko_usage_for_owner(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Option<crate::tunnel::PekoUsage>;

    /// ADR-099 D1: the approval requests waiting for the owner of the peko
    /// hosted here whose signing DID is `principal_did`, oldest first,
    /// when `person` (`user:hub:<account>`) is that owner; none otherwise
    /// (and none for a peko not hosted here).
    async fn peko_approvals_for_owner(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Vec<crate::tunnel::PekoApproval>;

    /// ADR-099 D2: apply `person`'s decision on approval request
    /// `approval_id` of the peko hosted here whose signing DID is
    /// `principal_did`, as the owner's `approval_decide` does, and say
    /// what happened. Refused unless `person` is the peko's owner.
    /// `from_runtime` is the runtime the decision came from (audited).
    #[allow(clippy::too_many_arguments)]
    async fn decide_peko_approval_for_owner(
        &self,
        principal_did: &str,
        person: &str,
        approval_id: &str,
        approve: bool,
        always: bool,
        from_runtime: &str,
    ) -> Result<String, String>;

    /// ADR-119 D6: carry out one browser `verb` for `person` on the
    /// browser of the peko hosted here whose signing DID is
    /// `principal_did`, as the viewer `computer:<from_runtime>`. Refused
    /// unless `person` is the peko's owner.
    async fn peko_browser_for_owner(
        &self,
        principal_did: &str,
        person: &str,
        verb: &str,
        args: &serde_json::Value,
        from_runtime: &str,
    ) -> Result<serde_json::Value, String>;
}
