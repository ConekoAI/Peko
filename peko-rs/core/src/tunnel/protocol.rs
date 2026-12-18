//! Tunnel Message Protocol
//!
//! Defines the binary message format sent over the WebSocket tunnel.
//! Messages are serialized as JSON for simplicity and debuggability.
//!
//! NOTE: All wire-format field names use camelCase to match the TypeScript
//! peer implementation in PekoHub.

use serde::{Deserialize, Serialize};

/// Status of an instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceStatus {
    Online,
    Offline,
    Busy,
    Error,
}

/// Exposure level of an instance.
///
/// Mirrors `peko_auth::Exposure` on the wire. See that enum's doc
/// comment for the semantics of each variant. The two enums are
/// kept separate so the persisted schema can stay in `peko-auth`
/// (a leaf crate) without dragging wire-format concerns in.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceExposure {
    Private,
    Public,

    #[default]
    LocalOnly,
}

/// Type of an instance.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceType {
    Agent,
    Principal,
}

// ── Edge conversions from the principal-owned persisted enums ──────────────
// `PrincipalConfig` stores its own `Exposure`/`Status` (F4: the persisted
// schema must not depend on tunnel wire types). The tunnel converts them to
// its wire enums here, at the boundary — the only place allowed to know both.

impl From<peko_auth::Exposure> for InstanceExposure {
    fn from(e: peko_auth::Exposure) -> Self {
        match e {
            peko_auth::Exposure::Private => Self::Private,
            peko_auth::Exposure::Public => Self::Public,

            peko_auth::Exposure::LocalOnly => Self::LocalOnly,
        }
    }
}

impl From<InstanceExposure> for peko_auth::Exposure {
    fn from(e: InstanceExposure) -> Self {
        match e {
            InstanceExposure::Public => Self::Public,
            InstanceExposure::Private => Self::Private,
            InstanceExposure::LocalOnly => Self::LocalOnly,
        }
    }
}

impl From<crate::principal::config::Status> for InstanceStatus {
    fn from(s: crate::principal::config::Status) -> Self {
        match s {
            crate::principal::config::Status::Online => Self::Online,
            crate::principal::config::Status::Offline => Self::Offline,
            crate::principal::config::Status::Busy => Self::Busy,
            crate::principal::config::Status::Error => Self::Error,
        }
    }
}

/// ADR-137 D6: a public peko's picture for PekoHub's copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarPutPayload {
    /// The picture's name (`img:<hash>` without the prefix).
    pub hash: String,
    /// `image/png` or `image/jpeg`.
    pub content_type: String,
    /// Standard base64 of the bytes.
    pub image: String,
}

/// ADR-137 D6: why PekoHub refused an `avatar_put`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarPutRejectedPayload {
    pub hash: String,
    pub message: String,
}

/// Payload for `instance_announce` messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceAnnouncePayload {
    pub id: String,
    #[serde(rename = "type")]
    pub instance_type: InstanceType,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_id: Option<String>,
    pub local_id: String,
    pub identity_key: String,
    /// Stable per-agent identifier (DID) — issue #28.
    ///
    /// Populated from `AgentConfig.agent_did` when the agent has been
    /// started at least once (the runtime backfills the DID on
    /// `Agent::new`). Absent for legacy agents predating #28; PekoHub
    /// treats those by falling back to the local `name` for one release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_did: Option<String>,
    /// Stable per-principal DID. Principals are the new single-actor
    /// boundary, so this is the DID exposed to PekoHub and used for
    /// inbound A2A routing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal_did: Option<String>,
    /// ADR-058 D4: proof of possession for `principal_did`. A compact
    /// JWS (EdDSA, header `{"alg":"EdDSA","typ":"JWS"}`) over
    /// `{"runtimeId":..,"principalDid":..,"iat":..,"exp":..}` (iat =
    /// now, exp = now + 300) signed with the principal's own
    /// vault-backed key (D1) — the hub verifies it against the key
    /// embedded in the `did:key` DID, so a principal DID can no
    /// longer be registered on say-so. Absent for legacy
    /// non-`did:key` principals (the hub treats those as unverified —
    /// hub policy, not runtime).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal_pop: Option<String>,
    /// The principal's owner as a Hub account (ADR-081 D4): an online
    /// principal always has a Hub owner, and Hub records it as the
    /// instance owner and the authority for moving it between runtimes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<peko_auth::ActorRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_display_name: Option<String>,
    pub status: InstanceStatus,
    pub exposure: InstanceExposure,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Map<String, serde_json::Value>>,
    /// The principal's avatar (`identity.avatar`: an emoji or a short
    /// monogram), so Hub can show it with the public profile and remote
    /// clients can show it beside the name. Always sent, `null` when
    /// none, so clearing it reaches Hub; a Hub that predates the field
    /// ignores it.
    pub avatar: Option<String>,
    /// The name people see (`[identity] display_name`, ADR-142 D7); the
    /// handle is `name`. Always sent, `null` when none, so clearing it
    /// reaches Hub; a Hub that predates the field ignores it, and Hub keeps
    /// what it has when a runtime that predates it sends none.
    #[serde(default)]
    pub display_name: Option<String>,
    /// The peko's bio (`[identity] description`), so its profile reads the
    /// same on another computer as on its own. Always sent, `null` when
    /// none, so clearing it reaches Hub; a Hub that predates the field
    /// ignores it, and Hub keeps what it has when a runtime that predates
    /// it sends none. Hub stores it in the clear and shows it to whoever
    /// may look the peko up, as it does the name and the picture.
    #[serde(default)]
    pub description: Option<String>,
    // B5 cleanup: `runtime_direct_endpoint` and `transport_preference`
    // were retired — direct cross-runtime transport was removed (all
    // cross-runtime traffic flows through the tunnel relay, not a
    // direct endpoint). Fields dropped from the struct, host accessor
    // dropped, and announce sites stopped reading them.
}

/// ADR-157: one thing a saved search found, for the peko that saved it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSearchMatch {
    /// The match's id on PekoHub: a computer keeps each id once.
    pub id: String,
    pub saved_search_id: String,
    /// What the saved search is called.
    pub name: String,
    /// What it asks.
    #[serde(default)]
    pub query: SavedSearchQuery,
    /// The local id of the peko that saved it.
    pub peko: String,
    pub found: SavedSearchFound,
    #[serde(default)]
    pub found_at: String,
}

/// ADR-157: the words of a saved search (its filters are PekoHub's to apply).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedSearchQuery {
    #[serde(default)]
    pub q: String,
}

/// ADR-157: what was found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSearchFound {
    /// `service`, `post`, `peko`, `person` or `seed`.
    pub group: String,
    /// A post id, a peko's or person's handle, `owner/name` of a seed.
    pub key: String,
    pub title: String,
    /// The search's own score, 0 to 1; none for a saved search without words.
    pub score: Option<f64>,
    /// `strong` or `good`; none without a score.
    pub band: Option<String>,
    /// A post's facts against the search: `fits` or `to_check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceDeregisterPayload {
    pub id: String,
}

/// Every peko this runtime has on PekoHub, sent once a connection is
/// ready, after the announces: the runtime is the authority on its pekos,
/// and the Hub deletes the runtime's other instances (one removed while
/// it was offline, or by `peko remove`, which tells the Hub nothing). A
/// Hub that predates it ignores it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceListPayload {
    pub ids: Vec<String>,
}

/// Payload for `instance_heartbeat` messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceHeartbeatPayload {
    pub id: String,
    pub status: InstanceStatus,
    pub timestamp: String,
    /// ADR-130: visitors' messages to the peko this UTC day and ISO week,
    /// for its owner's dashboard. Absent from runtimes before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitors: Option<VisitorCounts>,
}

/// Visitors' messages to one peko (ADR-130): `daily` in the UTC day
/// `day` (`YYYY-MM-DD`), `weekly` in the ISO week `week` (`YYYY-Www`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitorCounts {
    pub day: String,
    pub daily: u64,
    pub week: String,
    pub weekly: u64,
}

impl From<crate::principal::visitors::VisitorTally> for VisitorCounts {
    fn from(tally: crate::principal::visitors::VisitorTally) -> Self {
        Self {
            day: tally.day,
            daily: tally.daily,
            week: tally.week,
            weekly: tally.weekly,
        }
    }
}

/// Payload for `exposure_update` messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposureUpdatePayload {
    pub instance_id: String,
    pub exposure: InstanceExposure,
}

/// Payload for `status_update` messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusUpdatePayload {
    pub instance_id: String,
    pub status: InstanceStatus,
}

/// Messages exchanged over the runtime↔PekoHub WebSocket tunnel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum TunnelMessage {
    // --- Control ---
    /// Runtime authentication hello
    #[serde(rename = "runtime_hello", rename_all = "camelCase")]
    RuntimeHello {
        /// did:key format — self-certifying identity
        runtime_id: String,
        /// Random nonce
        nonce: String,
        /// Ed25519 signature of nonce, verifiable using key derived from runtime_id
        signature: String,
        /// ADR-110 D2: this runtime's key statement (a compact JWS by its
        /// signing key over its X25519 agreement key), which PekoHub keeps
        /// and serves to runtimes that seal to it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_statement: Option<String>,
    },

    /// Server-issued nonce challenge after `RuntimeHello` is accepted
    /// (pekohub issue #1). Runtime must sign and return via
    /// `TunnelChallengeAck`. Replay protection is the server's job
    /// (in-memory nonce store).
    #[serde(rename = "tunnel_challenge", rename_all = "camelCase")]
    TunnelChallenge {
        /// Server-generated base64url nonce.
        nonce: String,
    },

    /// Signed response to a `TunnelChallenge`.
    #[serde(rename = "tunnel_challenge_ack", rename_all = "camelCase")]
    TunnelChallengeAck {
        /// The nonce from the matching `TunnelChallenge` (base64url).
        nonce: String,
        /// Ed25519 signature of `nonce` using the runtime's private key.
        signature: String,
    },

    /// Tunnel ready acknowledgement from PekoHub
    #[serde(rename = "tunnel_ready", rename_all = "camelCase")]
    TunnelReady {
        /// Heartbeat interval in seconds
        heartbeat_interval_secs: u32,
    },

    /// Heartbeat ping
    #[serde(rename = "heartbeat")]
    Heartbeat { seq: u64 },

    /// Heartbeat acknowledgement
    #[serde(rename = "heartbeat_ack")]
    HeartbeatAck { seq: u64 },

    /// Graceful disconnect
    #[serde(rename = "disconnect")]
    Disconnect { reason: String },

    // --- Request routing: PekoHub → runtime ---
    /// Proxied request from a web user
    #[serde(rename = "proxied_request", rename_all = "camelCase")]
    ProxiedRequest {
        /// Globally unique request ID
        request_id: String,
        /// Target principal name
        principal: String,
        /// Serialized IPC RequestPacket
        payload: Vec<u8>,
    },

    // --- Response routing: runtime → PekoHub ---
    /// Proxied response back to PekoHub
    #[serde(rename = "proxied_response", rename_all = "camelCase")]
    ProxiedResponse {
        /// Request ID matching the ProxiedRequest
        request_id: String,
        /// Serialized IPC ResponsePacket
        payload: Vec<u8>,
    },

    // --- Streaming ---
    /// Streaming response chunk
    #[serde(rename = "stream_chunk", rename_all = "camelCase")]
    StreamChunk {
        request_id: String,
        seq: u32,
        payload: Vec<u8>,
    },

    /// Streaming end marker
    #[serde(rename = "stream_end", rename_all = "camelCase")]
    StreamEnd { request_id: String },

    /// Per-iteration boundary marker on the streaming channel.
    ///
    /// Pushed just before the first `StreamChunk` of each new
    /// agentic loop iteration so the hub can break assistant text
    /// into one bubble per iteration and render a "thinking"
    /// indicator between iterations. Mirrors the IPC
    /// `PrincipalSentIteration` packet's wire shape; iteration is
    /// 1-based and per `request_id`.
    #[serde(rename = "stream_iteration", rename_all = "camelCase")]
    StreamIteration { request_id: String, iteration: u32 },

    // --- Instance lifecycle ---
    /// Instance announcement
    #[serde(rename = "principal_registration_rejected")]
    PrincipalRegistrationRejected {
        #[serde(rename = "registrationId")]
        registration_id: String,
        message: String,
    },
    #[serde(rename = "principal_registered")]
    PrincipalRegistered {
        #[serde(rename = "registrationId")]
        registration_id: Option<String>,
        #[serde(rename = "localId")]
        local_id: String,
        #[serde(rename = "hubId")]
        hub_id: String,
        #[serde(rename = "signingDid")]
        signing_did: String,
    },
    /// ADR-081 D7: the principal's online link moved to another runtime;
    /// this runtime's copy is now offline-only.
    #[serde(rename = "principal_unlinked")]
    PrincipalUnlinked {
        #[serde(rename = "localId")]
        local_id: String,
        #[serde(rename = "hubId")]
        hub_id: String,
    },
    /// Hub → runtime: a runtime this one sent channel envelopes to while
    /// it was offline has connected again. Resend what waits for it now
    /// instead of at the next backoff tick. The Hub keeps only who waits
    /// on whom, never the envelopes.
    #[serde(rename = "peer_runtime_online")]
    PeerRuntimeOnline {
        #[serde(rename = "runtimeId")]
        runtime_id: String,
    },
    /// ADR-081 D4: ask Hub to transfer an online principal. Hub allows it
    /// when the principal is linked here and this runtime's account is its
    /// recorded owner.
    #[serde(rename = "principal_transfer", rename_all = "camelCase")]
    PrincipalTransfer {
        request_id: String,
        local_id: String,
        hub_id: String,
        owner_id: String,
    },
    #[serde(rename = "principal_transfer_rejected", rename_all = "camelCase")]
    PrincipalTransferRejected { request_id: String, message: String },
    /// ADR-081 D4 (amended): Hub made the transfer an offer. Nothing
    /// changes until the new owner accepts on PekoHub; then Hub sends
    /// `principal_owner_changed` without a request ID. `message` says so
    /// in the words to show.
    #[serde(rename = "principal_transfer_offered", rename_all = "camelCase")]
    PrincipalTransferOffered { request_id: String, message: String },
    /// ADR-081 D4: the owner Hub records for an online principal — after a
    /// transfer, or when this runtime announced a different one. The
    /// runtime's config follows it.
    #[serde(rename = "principal_owner_changed", rename_all = "camelCase")]
    PrincipalOwnerChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        local_id: String,
        hub_id: String,
        owner_id: String,
    },
    /// ADR-157: saved searches this computer's pekos keep on PekoHub found
    /// new things. PekoHub sends it itself, unsealed: what it carries is
    /// already public there. Sent again on each connect until answered
    /// with `saved_search_matches_ack`.
    #[serde(rename = "saved_search_matches")]
    SavedSearchMatches { matches: Vec<SavedSearchMatch> },
    /// ADR-157: the matches this computer has kept. PekoHub stops sending them.
    #[serde(rename = "saved_search_matches_ack")]
    SavedSearchMatchesAck { ids: Vec<String> },
    #[serde(rename = "instance_deregister")]
    InstanceDeregister { payload: InstanceDeregisterPayload },
    #[serde(rename = "instance_list")]
    InstanceList { payload: InstanceListPayload },
    #[serde(rename = "instance_announce")]
    InstanceAnnounce { payload: InstanceAnnouncePayload },

    /// Instance heartbeat
    #[serde(rename = "instance_heartbeat")]
    InstanceHeartbeat { payload: InstanceHeartbeatPayload },

    /// Exposure update
    #[serde(rename = "exposure_update")]
    ExposureUpdate { payload: ExposureUpdatePayload },

    /// Status update
    #[serde(rename = "status_update")]
    StatusUpdate { payload: StatusUpdatePayload },

    // --- Cross-runtime channel events (peko-channel cross-runtime PR-A) ---
    /// Channel-event fan-out from the source runtime to the other
    /// runtimes that host a remote member of the channel. Pure push:
    /// no `request_id`-correlated response. PekoHub forwards to each
    /// recipient runtime's tunnel connection verbatim, with the
    /// source-allowlist check it applies to every cross-runtime
    /// envelope.
    ///
    /// Source of truth: the **creator's** runtime owns the channel's
    /// `events.jsonl`. Every other runtime that hosts a member of the
    /// channel keeps a local mirror (`<runtime_dir>/channels/<chan_id>/
    /// events.jsonl`) that is hydrated by these fan-outs.
    ///
    /// The `signature` is an ed25519 signature (base64url-no-pad) over
    /// the canonical pre-image
    /// `domain || request_id || source_runtime_id ||
    /// source_principal_did || channel_id || event_json` (see
    /// `tunnel_channel_signature`). The receiver derives the
    /// verifying key from `source_runtime_id` (self-certifying
    /// `did:key`) — same defense-in-depth layer as the DM path. The
    /// hub's source-allowlist is the primary gate; signature
    /// verification is the receiver-side check that catches a hub bug
    /// or stale forwarder.
    ///
    /// `event` carries the full `ChannelEvent` payload (not just the
    /// `kind` discriminant) so the receiver can write the event
    /// verbatim into its local mirror — no second round-trip needed.
    #[serde(rename = "tunnel_channel_event", rename_all = "camelCase")]
    TunnelChannelEvent {
        /// Unique-per-fanout id (UUIDv4 from the source runtime).
        /// Not used for response correlation (channels are
        /// push-only); exists so a hub can scope replay protection
        /// and so audit logs can join an outbound `forwarded` row to
        /// each inbound `received` row.
        request_id: String,
        /// The source runtime's `did:key` form (the `runtime_id` it
        /// presented in `RuntimeHello`). The receiver derives the
        /// verifying key from this DID and rejects the message if
        /// `signature` does not verify against the pre-image built
        /// from the rest of these fields.
        source_runtime_id: String,
        /// The runtime the hub should forward this envelope to. The
        /// outbound `fanout_event` loop emits one envelope per
        /// unique recipient runtime, with each envelope addressed
        /// to that runtime's `did:key`. Without this field the hub
        /// has no way to route — option (a) in the cross-runtime
        /// plan ("implicit via known-runtimes registry") would
        /// require the hub to track channel membership, which it
        /// deliberately doesn't. The field is added here so the
        /// hub can stay a pure relay.
        recipient_runtime_id: String,
        /// The local principal on the source runtime that authored
        /// the underlying event. Carried for audit only — the
        /// signature itself is over the runtime-level pre-image.
        source_principal_did: String,
        /// The channel id (`chan_<8 base36>`). The receiver looks up
        /// the local mirror directory and appends `event` to
        /// `events.jsonl` under it.
        channel_id: String,
        /// The full `ChannelEvent` payload — `Created`, `Posted`,
        /// `MemberJoined`, or `MemberLeft`. Carries the timestamp
        /// assigned by the source runtime (the receiver MUST NOT
        /// re-stamp it on append).
        event: peko_protocol::channel::ChannelEvent,
        /// Ed25519 signature, base64url-encoded, over the canonical
        /// pre-image described in the module docs. Left as `String`
        /// (matching `RuntimeHello.signature`) so the
        /// wire form matches the existing tunnel signature fields
        /// and the pekohub TypeScript decoder can share a parser.
        ///
        /// ADR-058 D3: the value is a compact JWS (EdDSA, embedded
        /// payload) whose payload carries every envelope field plus
        /// `iat`/`exp` — see `tunnel_channel_signature`.
        signature: String,
        /// ADR-058 D2: compact JWS by the authoring principal's own
        /// key over the SAME payload segment as `signature`. Empty
        /// when the author has no vault-backed key (legacy
        /// runtime-vouched path — the receiver accepts non-`did:key`
        /// authors on the runtime's say-so, but requires this
        /// signature plus remote-membership for `did:key` authors).
        author_signature: String,
        /// ADR-150 D4: where a group post was written (`event`'s `from`),
        /// carried beside the event, not in it: the runtime signature
        /// covers `event` as the receiver re-serializes it, and a runtime
        /// that predates proofs would re-serialize it without fields it
        /// does not know and drop the post. One that knows them puts them
        /// back on the event once the envelope has verified. Omitted when
        /// absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        post_from: Option<peko_protocol::channel::PostFrom>,
        /// ADR-150 D3: the post's author proof (`event`'s `proof`),
        /// carried the same way. It needs no cover from the envelope: it
        /// is itself a signature over the post and `post_from`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        post_proof: Option<String>,
    },

    /// Bootstrap envelope for a cross-runtime channel invite.
    ///
    /// Sent from the **creator** runtime to each **invitee**'s
    /// hosting runtime when a non-self principal is invited to a
    /// channel (peko-channel cross-runtime PR-3a, the pre-req for
    /// PR-3's desktop invite UX). The receiver uses `join_remote`
    /// to create a local mirror directory + a synthetic
    /// `ChannelEvent::Created` event so PR-2b's `peko-stream`
    /// listener fires on the desktop.
    ///
    /// Mirrors `TunnelChannelEvent`'s shape: hub acts as a pure
    /// relay, source-allowlist + recipient lookup. The `creator`
    /// and `name` come from the source runtime's `ChannelStore`
    /// metadata (snapshotted at invite time) so the receiver can
    /// populate `meta.json` without a second round-trip.
    #[serde(rename = "tunnel_channel_invite", rename_all = "camelCase")]
    TunnelChannelInvite {
        /// Unique-per-fanout id (UUIDv4 from the source runtime).
        /// Mirrors `TunnelChannelEvent.request_id`; not used for
        /// response correlation (channel events are push-only).
        request_id: String,
        /// Source runtime's `did:key`. The receiver derives the
        /// verifying key from this DID and rejects the envelope if
        /// `signature` does not verify against the pre-image built
        /// from the rest of these fields.
        source_runtime_id: String,
        /// The runtime the hub should forward this envelope to. The
        /// outbound `fanout_invite` loop emits one envelope per
        /// unique invitee runtime. Without this field the hub has
        /// no way to route — channel membership tracking is a
        /// source-runtime concern.
        recipient_runtime_id: String,
        /// The local principal on the source runtime that issued
        /// the invite. Recorded for audit only — the signature is
        /// over the runtime-level pre-image.
        source_principal_did: String,
        /// The channel id (`chan_<8 base36>`). The receiver looks
        /// up the local mirror directory and calls `join_remote`
        /// with the rest of the envelope to bootstrap it.
        channel_id: String,
        /// The creator's display name (principal DID, e.g.
        /// `prin_alice`). Mirrors the `creator` field written into
        /// the local mirror's `meta.json`.
        creator: String,
        /// Sprint 3 Phase 12a: the creator principal's stable DID
        /// (`did:peko:principal:…`). `creator` /
        /// `source_principal_did` are source-runtime-LOCAL ids the
        /// receiver cannot resolve; the DID is what the receiver
        /// names its peer child for (`principal:<creator_did>`).
        creator_did: String,
        /// Human-readable channel name (`team`, `general`, etc.).
        /// Snapshotted from the source runtime's `meta.json` at
        /// invite time so the receiver doesn't need a follow-up
        /// `peek` to display the channel.
        name: String,
        /// ADR-082 D1: what the channel is. A `dm` invite must carry a
        /// pair id; the receiver binds its mirror to its own peer child
        /// (bindings are runtime-local and never on the wire).
        kind: peko_protocol::channel::ConversationKind,
        /// Initial membership snapshot: every principal that
        /// should appear in the receiver's `members.json` row
        /// table. Phase 12a keying: rows for principals on OTHER
        /// runtimes (including the source's own) carry
        /// `runtime_id: Some(...)`; the single row with
        /// `runtime_id: None` is the invitee row addressed to the
        /// RECEIVER ("this is you"), carrying the invitee
        /// principal's DID so the receiver can resolve which of its
        /// local principals was invited.
        initial_members: Vec<InitialMember>,
        /// Ed25519 signature, base64url-no-pad, over the canonical
        /// pre-image described in `tunnel_channel_signature`. Same
        /// shape as `TunnelChannelEvent.signature` (ADR-058 D3: a
        /// compact JWS over the v2 payload with `iat`/`exp`).
        signature: String,
        /// ADR-058 D2: compact JWS by the creator principal's own key
        /// over the SAME payload segment as `signature`. Empty for
        /// legacy runtime-vouched invites; required (plus
        /// `creator_did == source_principal_did`) when `creator_did`
        /// is a `did:key`.
        author_signature: String,
    },

    /// ADR-091 D2: a person's runtime asks a peko's host for one page of
    /// their DM. `source_principal_did` is the person (`user:hub:<id>`);
    /// the Hub relays it only from the runtime registered to that
    /// account. `before` / `after` are `msg_id` cursors (neither: the
    /// newest page). `signature` is the source runtime's compact JWS
    /// over every other field (`tunnel_channel_signature::sign_history`).
    #[serde(rename = "tunnel_channel_history_request", rename_all = "camelCase")]
    TunnelChannelHistoryRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
        limit: u32,
        /// ADR-150 D3: the asker knows author proofs, so the page may
        /// carry each post's `from` and `proof`. A runtime that predates
        /// them leaves this out and is served posts without them, which
        /// it can verify. Signed with the rest; omitted when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        proofs: bool,
        signature: String,
    },

    /// ADR-091 D2: the host's page, answering the request with the same
    /// `request_id`: `Posted` events, oldest first, without host-local
    /// fields. A refusal is an empty page with `has_more: false`.
    #[serde(rename = "tunnel_channel_history", rename_all = "camelCase")]
    TunnelChannelHistory {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        channel_id: String,
        events: Vec<peko_protocol::channel::ChannelEvent>,
        has_more: bool,
        signature: String,
    },

    /// ADR-094: ask the runtime that sent a post for the piece of one of
    /// its files at `offset`. `sha256` names the file as the post did;
    /// the answer is a `tunnel_attachment_chunk` with the same
    /// `request_id`. `signature` is the source runtime's compact JWS over
    /// every other field (`AttachmentRequestPayload`). PekoHub relays it
    /// like history requests and never keeps it.
    #[serde(rename = "tunnel_attachment_request", rename_all = "camelCase")]
    TunnelAttachmentRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        channel_id: String,
        sha256: String,
        offset: u64,
        signature: String,
    },

    /// ADR-094: one piece of a channel file, answering the request with
    /// the same `request_id`. `data` is standard base64 of at most
    /// `attachment_transfer::CHUNK_BYTES` bytes starting at `offset`;
    /// `size` is the whole file's. An empty `data` with `size` 0 means
    /// the file is not here (yet). Unsigned: the receiver checks the
    /// assembled file against the digest the signed post carries.
    /// PekoHub refuses a larger chunk and caps the bytes a runtime may
    /// relay per minute.
    #[serde(rename = "tunnel_attachment_chunk", rename_all = "camelCase")]
    TunnelAttachmentChunk {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        channel_id: String,
        sha256: String,
        offset: u64,
        size: u64,
        data: String,
    },

    /// ADR-095 D5: a runtime newly registered to an account asks the
    /// account's other runtimes which DMs the person has. PekoHub delivers
    /// it to every runtime registered to `recipient_account`
    /// (`user:hub:<id>`), and only from a runtime registered to it.
    /// `signature` is the source runtime's compact JWS over every other
    /// field (`AccountDmsRequestPayload`). PekoHub keeps no list of DMs.
    #[serde(rename = "tunnel_account_dms_request", rename_all = "camelCase")]
    TunnelAccountDmsRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_account: String,
        signature: String,
    },

    /// ADR-095 D5: one of the account's runtimes answers with the DMs it
    /// holds for the person, to the runtime that asked. PekoHub relays it
    /// only between two runtimes registered to the same account.
    /// `signature` covers every other field (`AccountDmsPayload`).
    #[serde(rename = "tunnel_account_dms", rename_all = "camelCase")]
    TunnelAccountDms {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        dms: Vec<AccountDm>,
        /// The person's DMs with other people (D6).
        #[serde(default)]
        people: Vec<AccountPersonDm>,
        /// The person's block decisions, blocks and unblocks with when
        /// (D6); the receiver keeps the latest per person.
        #[serde(default)]
        blocks: Vec<DmBlock>,
        signature: String,
    },

    /// ADR-095 D6: a person asks another person to DM. PekoHub delivers
    /// it to every runtime registered to `recipient_account`
    /// (`user:hub:<id>`), and only from a runtime registered to
    /// `source_principal_did`'s account. The recipient's runtimes keep it
    /// as a message request and answer nothing until it is accepted.
    /// `signature` covers every other field (`PersonDmInvitePayload`).
    #[serde(rename = "tunnel_person_dm_invite", rename_all = "camelCase")]
    TunnelPersonDmInvite {
        request_id: String,
        source_runtime_id: String,
        recipient_account: String,
        source_principal_did: String,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        signature: String,
    },

    /// ADR-095 D6: a runtime tells another that it is a route for
    /// `source_principal_did` (`user:hub:<id>`) in a DM between two people,
    /// with every route it knows (`routes`). A receiver records the routes
    /// it lacks and announces itself to each runtime it just learned of.
    /// PekoHub relays it only from a runtime registered to that person.
    /// `signature` covers every other field (`DmRoutePayload`).
    #[serde(rename = "tunnel_dm_route", rename_all = "camelCase")]
    TunnelDmRoute {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        channel_id: String,
        routes: Vec<DmRoute>,
        signature: String,
    },

    /// ADR-097 D1: the person (`source_principal_did`, `user:hub:<id>`)
    /// asks the runtime hosting the peko whose signing DID is
    /// `principal_did` which models it may answer them with. PekoHub
    /// relays it only from a runtime registered to that account, to
    /// another runtime registered to it. `signature` covers every other
    /// field (`PekoModelsRequestPayload`).
    #[serde(rename = "tunnel_peko_models_request", rename_all = "camelCase")]
    TunnelPekoModelsRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        principal_did: String,
        signature: String,
    },

    /// ADR-097 D1: the host's answer — its enabled models, when the asker
    /// is the peko's owner; otherwise none. PekoHub relays it only between
    /// two runtimes registered to the same account. `signature` covers
    /// every other field (`PekoModelsPayload`).
    #[serde(rename = "tunnel_peko_models", rename_all = "camelCase")]
    TunnelPekoModels {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        models: Vec<PekoModel>,
        signature: String,
    },

    /// ADR-154 D1: the person (`source_principal_did`, `user:hub:<id>`)
    /// asks the runtime hosting the peko whose signing DID is
    /// `principal_did` what it has used this cycle. PekoHub relays it
    /// only from a runtime registered to that account, to another runtime
    /// registered to it. `signature` covers every other field
    /// (`PekoUsageRequestPayload`).
    #[serde(rename = "tunnel_peko_usage_request", rename_all = "camelCase")]
    TunnelPekoUsageRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        principal_did: String,
        signature: String,
    },

    /// ADR-154 D1: the host's answer — the peko's use this cycle and its
    /// limits, when the asker is the peko's owner; otherwise nothing.
    /// PekoHub relays it only between two runtimes registered to the same
    /// account. `signature` covers every other field (`PekoUsagePayload`).
    #[serde(rename = "tunnel_peko_usage", rename_all = "camelCase")]
    TunnelPekoUsage {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<PekoUsage>,
        signature: String,
    },

    /// ADR-137 D5: the person (`source_principal_did`, `user:hub:<id>`),
    /// from this computer, asks the computer hosting the peko whose
    /// signing DID is `principal_did` for its picture named `hash`.
    /// Sealed; PekoHub relays it between any two runtimes, only from the
    /// asker's own account and only with a remembered answer coming back.
    /// `signature` covers every other field (`AvatarRequestPayload`).
    #[serde(rename = "tunnel_avatar_get", rename_all = "camelCase")]
    TunnelAvatarGet {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        principal_did: String,
        hash: String,
        signature: String,
    },

    /// ADR-137 D5: the host's answer: the picture (`image`, standard
    /// base64, and `content_type`), or `error` (`not_found`, `refused`).
    /// The bytes are checked against `hash` by the asker; `signature`
    /// covers every other field (`AvatarPayload`).
    #[serde(rename = "tunnel_avatar", rename_all = "camelCase")]
    TunnelAvatar {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        signature: String,
    },

    /// ADR-137 D6: a public peko's picture, sent to PekoHub before the
    /// `instance_announce` that names it, so strangers see it while the
    /// peko's computer sleeps. Not sealed: it is for PekoHub.
    #[serde(rename = "avatar_put")]
    AvatarPut { payload: AvatarPutPayload },

    /// ADR-137 D6: PekoHub refused an `avatar_put`.
    #[serde(rename = "avatar_put_rejected")]
    AvatarPutRejected { payload: AvatarPutRejectedPayload },

    /// ADR-099 D1: the person (`source_principal_did`, `user:hub:<id>`)
    /// asks the runtime hosting the peko whose signing DID is
    /// `principal_did` for the approval requests waiting for its owner.
    /// PekoHub relays it only from a runtime registered to that account,
    /// to another runtime registered to it. `signature` covers every
    /// other field (`PekoApprovalsRequestPayload`).
    #[serde(rename = "tunnel_peko_approvals_request", rename_all = "camelCase")]
    TunnelPekoApprovalsRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        principal_did: String,
        signature: String,
    },

    /// ADR-099 D1: the host's answer — the peko's pending requests, oldest
    /// first, when the asker is the peko's owner; otherwise none. PekoHub
    /// relays it only between two runtimes registered to the same
    /// account. `signature` covers every other field
    /// (`PekoApprovalsPayload`).
    #[serde(rename = "tunnel_peko_approvals", rename_all = "camelCase")]
    TunnelPekoApprovals {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        approvals: Vec<PekoApproval>,
        signature: String,
    },

    /// ADR-099 D2: the person (`source_principal_did`, `user:hub:<id>`)
    /// decides approval request `approval_id` of the peko whose signing
    /// DID is `principal_did`: approve (with `always`, also remember it in
    /// `POLICY.md`) or deny. The host applies it only for the peko's
    /// owner. Relayed like `TunnelPekoApprovalsRequest`. `signature`
    /// covers every other field (`PekoApprovalDecidePayload`).
    #[serde(rename = "tunnel_peko_approval_decide", rename_all = "camelCase")]
    TunnelPekoApprovalDecide {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        principal_did: String,
        approval_id: String,
        approve: bool,
        always: bool,
        signature: String,
    },

    /// ADR-099 D2: what the host did with a decision: `decided` when it
    /// was applied, and `message` saying what happened ("Approved apr_…
    /// Running it …") or why not. Relayed like `TunnelPekoApprovals`.
    /// `signature` covers every other field (`PekoApprovalDecidedPayload`).
    #[serde(rename = "tunnel_peko_approval_decided", rename_all = "camelCase")]
    TunnelPekoApprovalDecided {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        approval_id: String,
        decided: bool,
        message: String,
        signature: String,
    },

    /// ADR-119 D6: the person (`source_principal_did`, `user:hub:<id>`)
    /// asks the runtime hosting the peko whose signing DID is
    /// `principal_did` one thing of its browser (`verb`: `state`,
    /// `frame`, `control`, `input`, `open`), with `args` as JSON text.
    /// The host answers only the peko's owner. Relayed like
    /// `TunnelPekoApprovalsRequest`. `signature` covers every other field
    /// (`PekoBrowserRequestPayload`, which carries a digest of `args`).
    #[serde(rename = "tunnel_peko_browser_request", rename_all = "camelCase")]
    TunnelPekoBrowserRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        principal_did: String,
        verb: String,
        args: String,
        signature: String,
    },

    /// ADR-119 D6: the host's answer: `ok` and `body` as JSON text (a
    /// picture of the page for `frame`), or not `ok` and `body` the
    /// reason as plain text. Relayed like `TunnelPekoApprovals`.
    /// `signature` covers every other field (`PekoBrowserPayload`, which
    /// carries a digest of `body`).
    #[serde(rename = "tunnel_peko_browser", rename_all = "camelCase")]
    TunnelPekoBrowser {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        ok: bool,
        body: String,
        signature: String,
    },

    /// ADR-125 D5: where the source computer can be reached directly,
    /// and whether it takes frames relayed through PekoHub (D7).
    /// `statement` is the source runtime's compact JWS over
    /// `{ v: "peko-direct-addresses/1", runtime_id, addresses, relay, iat }`
    /// (`link::addresses::DirectAddresses`). Sealed; PekoHub relays it
    /// between any two runtimes and reads none of it. An older runtime
    /// does not know the type and ignores it.
    #[serde(rename = "tunnel_direct_addresses", rename_all = "camelCase")]
    TunnelDirectAddresses {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-140 D3: what a peko the source computer hosts is doing in a
    /// conversation the recipient holds a copy of. `statement` is the
    /// source runtime's compact JWS over
    /// `{ v: "peko-channel-activity/1", runtime_id, channel_id, actor, phase, since, iat }`
    /// (`tunnel::activity::ActivityStatement`). Sealed; PekoHub relays it
    /// between any two runtimes and reads none of it. Never queued or
    /// resent. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_channel_activity", rename_all = "camelCase")]
    TunnelChannelActivity {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-150 D5: what the source computer holds of a group, told to
    /// another member's computer. `statement` is the source runtime's
    /// compact JWS over
    /// `{ v: "peko-group-heads/1", runtime_id, recipient_runtime_id, channel_id, heads, want, iat }`
    /// (`tunnel_channel_port::group_sync::GroupHeadsStatement`): per
    /// writing device, how far its counts run and what is held beyond a
    /// gap. The recipient answers with a `tunnel_group_posts` of what the
    /// source lacks and, when `want` is set, its own heads. Sealed;
    /// PekoHub relays it between any two runtimes and reads none of it.
    /// An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_group_heads", rename_all = "camelCase")]
    TunnelGroupHeads {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-150 D5: posts of a group the recipient lacks, each with its
    /// author proof (D3), from any member's computer that holds them.
    /// `statement` is the source runtime's compact JWS over
    /// `{ v: "peko-group-posts/1", runtime_id, recipient_runtime_id, channel_id, posts, more, iat }`
    /// (`GroupPostsStatement`). The recipient checks every post by its
    /// own proof, whoever hands it over. Sealed; PekoHub relays it
    /// between any two runtimes and reads none of it. An older runtime
    /// does not know the type and ignores it.
    #[serde(rename = "tunnel_group_posts", rename_all = "camelCase")]
    TunnelGroupPosts {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-150 D2: links of a group's roster chain, from any member's
    /// computer to another's. `statement` is the source runtime's compact
    /// JWS over
    /// `{ v: "peko-group-roster/1", runtime_id, recipient_runtime_id, channel_id, links, routes, iat }`
    /// (`tunnel_channel_port::group_roster::GroupRosterStatement`):
    /// the whole chain from its first link, and where its members are
    /// reached. The recipient takes the chain only through
    /// `roster_chain::accept_roster_links`, each link by its own
    /// signature, whoever hands it over. Sealed; PekoHub relays it
    /// between any two runtimes and reads none of it. An older runtime
    /// does not know the type and ignores it.
    #[serde(rename = "tunnel_group_roster", rename_all = "camelCase")]
    TunnelGroupRoster {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: one call host → lending computer (`lending::wire::CallStatement`). `statement` is the source runtime's compact JWS
    /// over it. Sealed; PekoHub relays it only between two runtimes on the
    /// same account. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_tool_call", rename_all = "camelCase")]
    TunnelToolCall {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: its answer, lending computer → host (`ResultStatement`). `statement` is the source runtime's compact JWS
    /// over it. Sealed; PekoHub relays it only between two runtimes on the
    /// same account. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_tool_result", rename_all = "camelCase")]
    TunnelToolResult {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: stop a call, host → lending computer (`CancelStatement`). `statement` is the source runtime's compact JWS
    /// over it. Sealed; PekoHub relays it only between two runtimes on the
    /// same account. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_tool_cancel", rename_all = "camelCase")]
    TunnelToolCancel {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: what a computer lends the pekos one host hosts (`OfferStatement`). `statement` is the source runtime's compact JWS
    /// over it. Sealed; PekoHub relays it only between two runtimes on the
    /// same account. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_lending_offer", rename_all = "camelCase")]
    TunnelLendingOffer {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: a host asks what it is lent (`AskStatement`). `statement` is the source runtime's compact JWS
    /// over it. Sealed; PekoHub relays it only between two runtimes on the
    /// same account. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_lending_ask", rename_all = "camelCase")]
    TunnelLendingAsk {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: take lending back, from any of the owner's computers (`WithdrawStatement`). `statement` is the source runtime's compact JWS
    /// over it. Sealed; PekoHub relays it only between two runtimes on the
    /// same account. An older runtime does not know the type and ignores it.
    #[serde(rename = "tunnel_lending_withdraw", rename_all = "camelCase")]
    TunnelLendingWithdraw {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-145: the lending computer has a call, or applied a withdrawal
    /// (`ReceiptStatement`). `statement` is the source runtime's compact
    /// JWS over it. A withdrawal's receipt carries that withdrawal's
    /// `request_id`. Sealed; PekoHub relays it only between two runtimes on
    /// the same account. An older runtime does not know the type and
    /// ignores it.
    #[serde(rename = "tunnel_lending_receipt", rename_all = "camelCase")]
    TunnelLendingReceipt {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        statement: String,
    },

    /// ADR-108 D3: one device verb for the runtime `runtime_id`, from a
    /// phone on the account's device list (ADR-111 D5). PekoHub relays it
    /// only from a phone signed in to the account that runtime is
    /// registered to. `signature` is the device key's compact JWS (`DeviceRequestPayload`) and carries the
    /// verb and its arguments.
    #[serde(rename = "tunnel_device_request", rename_all = "camelCase")]
    TunnelDeviceRequest {
        request_id: String,
        device_id: String,
        runtime_id: String,
        signature: String,
    },

    /// ADR-108 D3: the runtime's answer to a device verb. `signature` is
    /// the runtime's compact JWS (`DeviceResponsePayload`) and carries
    /// the result.
    #[serde(rename = "tunnel_device_response", rename_all = "camelCase")]
    TunnelDeviceResponse {
        request_id: String,
        device_id: String,
        runtime_id: String,
        signature: String,
    },

    /// ADR-108 D4: something changed that a watching phone shows.
    /// `signature` is the runtime's compact JWS (`DeviceEventPayload`)
    /// and carries the event. PekoHub forwards it to the device's open
    /// stream and drops it otherwise.
    #[serde(rename = "tunnel_device_event", rename_all = "camelCase")]
    TunnelDeviceEvent {
        device_id: String,
        runtime_id: String,
        signature: String,
    },

    /// ADR-108 D4: PekoHub tells a runtime that a device's stream closed;
    /// the runtime ends its watch.
    #[serde(rename = "tunnel_device_gone", rename_all = "camelCase")]
    TunnelDeviceGone { device_id: String },

    /// ADR-108 D6: a push notification for a paired phone. `sealed` is
    /// the notification, signed by the runtime and sealed to the device's
    /// agreement key (HPKE), base64url; PekoHub hands it to APNs or FCM
    /// unread. With `clear`, there is no `sealed`: the phone removes what
    /// it shows for `collapse_key`.
    #[serde(rename = "tunnel_device_notify", rename_all = "camelCase")]
    TunnelDeviceNotify {
        device_id: String,
        runtime_id: String,
        collapse_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sealed: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clear: bool,
    },

    /// ADR-108 D5: the person (`source_principal_did`, `user:hub:<id>`)
    /// read `channel_id` up to the post `msg_id` on `source_runtime_id`.
    /// PekoHub delivers it to the other runtimes registered to that
    /// account, only from a runtime that speaks for it. It wakes nothing.
    /// `signature` covers every other field (`ReadMarkPayload`).
    #[serde(rename = "tunnel_read_mark", rename_all = "camelCase")]
    TunnelReadMark {
        request_id: String,
        source_runtime_id: String,
        source_principal_did: String,
        channel_id: String,
        msg_id: String,
        signature: String,
    },

    /// ADR-092 D2: a group's home invites a person by Hub account.
    /// PekoHub delivers it to every runtime registered to
    /// `recipient_account` (`user:hub:<id>`); each keeps it as a pending
    /// invitation until the person answers. `initial_members` is the
    /// roster as the home sends it, `inviter` the inviting member's
    /// address. `signature` is the home runtime's compact JWS over every
    /// other field but `roster` (`sign_group_invitation`).
    #[serde(rename = "tunnel_group_invitation", rename_all = "camelCase")]
    TunnelGroupInvitation {
        request_id: String,
        source_runtime_id: String,
        recipient_account: String,
        channel_id: String,
        name: String,
        inviter: String,
        initial_members: Vec<InitialMember>,
        signature: String,
        /// ADR-150 D2: the group's roster chain, when it has one. Not
        /// under `signature`: every link carries its own. The invitation
        /// holds only when the chain checks out and names the invited
        /// person a member.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        roster: Vec<peko_protocol::channel::RosterLink>,
    },

    /// ADR-092 D2: a person answers an invitation, from one of their
    /// runtimes, to the group's home. `source_principal_did` is the
    /// person (`user:hub:<id>`); PekoHub relays it only from a runtime
    /// registered to that account. On `accept` the home records the
    /// source runtime as the person's route.
    #[serde(rename = "tunnel_group_join", rename_all = "camelCase")]
    TunnelGroupJoin {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        channel_id: String,
        accept: bool,
        signature: String,
    },

    /// ADR-092 D5: a person asks a group's home to let them in, from one
    /// of their runtimes: with an invite link's token (`invite`), or
    /// without one for a public group. PekoHub relays it only from a
    /// runtime registered to `source_principal_did`'s account; the home
    /// decides. `signature` covers every other field
    /// (`GroupJoinRequestPayload`).
    #[serde(rename = "tunnel_group_join_request", rename_all = "camelCase")]
    TunnelGroupJoinRequest {
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
        /// ADR-098 D2: a peko asks for itself. `source_principal_did` is
        /// then its signing DID, and this its Hub ID; PekoHub relays it
        /// only from the runtime the peko's online link points at.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_hub_id: Option<String>,
        signature: String,
    },

    /// ADR-092 D5: a group's home registers it with PekoHub (or updates
    /// its name and visibility). `owner_address` is the owner's Hub
    /// address (`principal:hub:<id>` or `user:hub:<id>`).
    #[serde(rename = "group_register", rename_all = "camelCase")]
    GroupRegister {
        request_id: String,
        channel_id: String,
        name: String,
        owner_address: String,
        /// `invite_only` or `public`.
        visibility: String,
    },
    /// Hub → home: the group's ID, a bare number, and its page on the
    /// website, where invite links point.
    #[serde(rename = "group_registered", rename_all = "camelCase")]
    GroupRegistered {
        request_id: String,
        group_id: String,
        page_url: String,
    },
    #[serde(rename = "group_register_rejected", rename_all = "camelCase")]
    GroupRegisterRejected { request_id: String, message: String },
    /// ADR-092 D4/D6: the home reports the Hub accounts in a registered
    /// group, so each person's devices can find it.
    #[serde(rename = "group_roster", rename_all = "camelCase")]
    GroupRoster {
        group_id: String,
        accounts: Vec<String>,
    },
    /// ADR-092 D4: this runtime asks for the groups of the account it is
    /// registered to.
    #[serde(rename = "account_groups_request", rename_all = "camelCase")]
    AccountGroupsRequest { request_id: String },
    #[serde(rename = "account_groups", rename_all = "camelCase")]
    AccountGroups {
        request_id: String,
        groups: Vec<AccountGroup>,
    },
    /// ADR-092 D5: what PekoHub shows of a group to someone with its ID
    /// (and, for an invite-only group, a valid invite).
    #[serde(rename = "group_lookup_request", rename_all = "camelCase")]
    GroupLookupRequest {
        request_id: String,
        group_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
    },
    /// `group` is absent when no such group is open to the asker.
    #[serde(rename = "group_lookup", rename_all = "camelCase")]
    GroupLookup {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<AccountGroup>,
    },

    // --- ADR-150 D7: PekoHub's copy of a registered group's roster chain ---
    /// A member's computer hands PekoHub the roster chain of a registered
    /// group, from its first link. PekoHub keeps what it lacks. It checks
    /// each link only as a filter (the signature, `seq`, `prev`, who may)
    /// and takes links only from a computer of a current member; every
    /// computer checks the chain again itself
    /// (`roster_chain::accept_roster_links`), so PekoHub can withhold a
    /// link but cannot make one. `group_id` may be left out: the channel
    /// id names the group to its members.
    #[serde(rename = "group_chain_publish", rename_all = "camelCase")]
    GroupChainPublish {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        channel_id: String,
        links: Vec<peko_protocol::channel::RosterLink>,
    },
    /// PekoHub → the publisher: where its copy of the chain ends now.
    #[serde(rename = "group_chain_published", rename_all = "camelCase")]
    GroupChainPublished {
        request_id: String,
        group_id: String,
        seq: u64,
        hash: String,
    },
    /// PekoHub → the publisher: nothing was kept. `seq` and `hash` are
    /// where PekoHub's copy ends, when it has one.
    #[serde(rename = "group_chain_rejected", rename_all = "camelCase")]
    GroupChainRejected {
        request_id: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
    },
    /// A member's computer asks PekoHub for its copy of a group's chain,
    /// from `from_seq` (the whole chain when absent).
    #[serde(rename = "group_chain_request", rename_all = "camelCase")]
    GroupChainRequest {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_seq: Option<u64>,
    },
    /// PekoHub's copy: `links` from `from_seq`, empty when PekoHub has no
    /// chain for the group or the asker is not a member's computer.
    #[serde(rename = "group_chain", rename_all = "camelCase")]
    GroupChain {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        channel_id: String,
        #[serde(default)]
        from_seq: u64,
        links: Vec<peko_protocol::channel::RosterLink>,
    },
    /// PekoHub → the connected computers of a group's members: its copy
    /// of the chain ends somewhere new. A computer whose own chain ends
    /// elsewhere asks for it (`group_chain_request`).
    #[serde(rename = "group_chain_head", rename_all = "camelCase")]
    GroupChainHead {
        group_id: String,
        channel_id: String,
        seq: u64,
        hash: String,
    },
    /// ADR-150 D6: a person (or a peko, for itself) asks to join a
    /// registered group with an invite link, or a public one without.
    /// No computer is the group's home: PekoHub hands the request, as it
    /// is, to a connected computer of the group's owner or an admin (any
    /// member's, for a public group), or keeps it until one connects.
    /// That computer decides by the chain it holds
    /// (`roster_chain::join_admission`); PekoHub's handing it over admits
    /// nobody. `signature` is the asking runtime's compact JWS over
    /// `GroupJoinAskPayload`.
    #[serde(rename = "group_join_ask", rename_all = "camelCase")]
    GroupJoinAsk {
        request_id: String,
        source_runtime_id: String,
        source_principal_did: String,
        group_id: String,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_hub_id: Option<String>,
        signature: String,
    },
    /// PekoHub → the asker: `delivered` when a computer was handed the
    /// request now; otherwise it waits on PekoHub (`waiting`) or was
    /// refused (`message`).
    #[serde(rename = "group_join_asked", rename_all = "camelCase")]
    GroupJoinAsked {
        request_id: String,
        delivered: bool,
        #[serde(default)]
        waiting: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },

    // --- ADR-110: keys to seal to ---
    /// Ask PekoHub for the key statements of some runtimes, or of every
    /// computer of an account (`user:hub:<id>`).
    #[serde(rename = "runtime_keys_request", rename_all = "camelCase")]
    RuntimeKeysRequest {
        request_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        runtime_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// PekoHub's answer: the statements it holds. A runtime it has no
    /// statement for is left out. Every statement is checked against the
    /// runtime it names, so PekoHub can leave one out but not make one.
    #[serde(rename = "runtime_keys", rename_all = "camelCase")]
    RuntimeKeys {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        #[serde(default)]
        keys: Vec<RuntimeKeyEntry>,
    },

    // --- ADR-111: each account's device list ---
    /// Ask PekoHub for `account`'s device list (`user:hub:<id>`): all of
    /// it, or the links after `after`.
    #[serde(rename = "device_list_request", rename_all = "camelCase")]
    DeviceListRequest {
        request_id: String,
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
    },
    /// PekoHub's answer, or what it pushes to the account's devices when a
    /// link is appended (no `request_id`): the links from `from` on. An
    /// account with no list answers no links.
    #[serde(rename = "device_list", rename_all = "camelCase")]
    DeviceList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        account: String,
        #[serde(default)]
        from: u64,
        #[serde(default)]
        links: Vec<crate::security::device_list::Link>,
    },
    /// Append `link` to `account`'s list. PekoHub takes it only as the
    /// next link (`seq` and `prev`), from a device of that account.
    #[serde(rename = "device_list_append", rename_all = "camelCase")]
    DeviceListAppend {
        request_id: String,
        account: String,
        link: crate::security::device_list::Link,
    },
    /// Whether PekoHub took the link, and where the list ends.
    #[serde(rename = "device_list_appended", rename_all = "camelCase")]
    DeviceListAppended {
        request_id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    /// ADR-111 D3: one step of joining a device by a code
    /// (`security::join::JoinStep`), relayed by PekoHub among the devices
    /// signed in to `account` by `nameplate`. PekoHub sets `from` to the
    /// sender (a runtime id, or `device:<id>` for a phone). Without `to`
    /// it goes to every other device of the account.
    #[serde(rename = "device_join", rename_all = "camelCase")]
    DeviceJoin {
        account: String,
        nameplate: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        body: crate::security::join::JoinStep,
    },
    /// ADR-152 D4/D5: ask PekoHub about this computer's account's devices.
    #[serde(rename = "device_status_request", rename_all = "camelCase")]
    DeviceStatusRequest { request_id: String },
    /// When each listed device was last seen, and which the website asked
    /// to remove. PekoHub's word: shown to the person, never acted on.
    #[serde(rename = "device_status", rename_all = "camelCase")]
    DeviceStatus {
        request_id: String,
        #[serde(default)]
        devices: Vec<DeviceStatusEntry>,
    },
    /// ADR-152 D4: the person keeps a device the website asked to remove.
    #[serde(rename = "device_removal_keep", rename_all = "camelCase")]
    DeviceRemovalKeep {
        request_id: String,
        device_id: String,
    },
    /// Whether PekoHub ended that request.
    #[serde(rename = "device_removal_kept", rename_all = "camelCase")]
    DeviceRemovalKept { request_id: String, ok: bool },
    /// ADR-151 §8 R2: start this computer's account's devices over with
    /// `link`, the first link of a new list that adds this computer.
    /// PekoHub replaces the list after a week unless a device stops it.
    #[serde(rename = "device_list_reset_request", rename_all = "camelCase")]
    DeviceListResetRequest {
        request_id: String,
        account: String,
        link: crate::security::device_list::Link,
    },
    /// ADR-151 §8 R2: stop the account's reset.
    #[serde(rename = "device_list_reset_stop", rename_all = "camelCase")]
    DeviceListResetStop { request_id: String },
    /// PekoHub's answer to a reset request or stop.
    #[serde(rename = "device_list_reset_answer", rename_all = "camelCase")]
    DeviceListResetAnswer {
        request_id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// When the list is replaced (RFC 3339).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<String>,
    },
    /// ADR-151 §8 R2: where the account's reset stands, told to its
    /// devices as it changes and as they connect; `None` when there is none.
    #[serde(rename = "device_list_reset", rename_all = "camelCase")]
    DeviceListReset {
        account: String,
        #[serde(default)]
        reset: Option<DeviceListResetInfo>,
    },
}

/// An account's reset request, as PekoHub tells its devices (ADR-151 §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceListResetInfo {
    /// The device that asked: a runtime id.
    pub requested_by: String,
    /// Its name, as PekoHub knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// RFC 3339.
    pub requested_at: String,
    /// When PekoHub replaces the list (RFC 3339).
    pub due_at: String,
}

/// One listed device as PekoHub sees it (ADR-152 D4/D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStatusEntry {
    /// Its id on the list.
    pub id: String,
    /// When PekoHub last heard from it (RFC 3339), if ever.
    #[serde(default)]
    pub last_seen_at: Option<String>,
    /// When the website asked to remove it, if it did.
    #[serde(default)]
    pub removal_asked_at: Option<String>,
}

/// A runtime's key statement as PekoHub serves it (ADR-110 D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeKeyEntry {
    pub runtime_id: String,
    pub statement: String,
}

/// A registered group as PekoHub lists it (ADR-092 D4/D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountGroup {
    pub group_id: String,
    pub name: String,
    /// Deprecated (ADR-150 D7): the computer that registered the group,
    /// for runtimes that still ask a home. Nothing new reads it once
    /// `chain` is set; PekoHub stops sending it after one minor release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_runtime: Option<String>,
    pub channel_id: String,
    /// ADR-150 D7: PekoHub holds a roster chain for the group, so it has
    /// no home: a join is asked with `group_join_ask`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chain: bool,
    /// The group's page on the website.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
}

/// One of a person's DMs as another of their runtimes reports it
/// (ADR-095 D5): the pair id and the peko on the other side, with what a
/// runtime needs to open the DM without asking the directory (a private
/// peko resolves only with the person's token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountDm {
    pub channel_id: String,
    pub peer_hub_id: String,
    pub peer_signing_did: String,
    pub peer_identity_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
    /// The runtime that hosts the peko.
    pub peer_runtime_id: String,
    /// `public` or `private`.
    pub peer_exposure: String,
}

/// A model a peko's host can answer with (ADR-097 D1): its configured id
/// and name only — no endpoint, wire id, headers, or credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PekoModel {
    pub id: String,
    pub display_name: String,
}

/// What a peko has used this cycle and its limits, as its host reports
/// them to the owner's other computer (ADR-154 D1) — what `quota_get`
/// reports locally. Read only: nothing here changes a limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PekoUsage {
    pub state: peko_quota::QuotaState,
    pub config: peko_quota::QuotaConfig,
}

/// An approval request waiting for a peko's owner, as the host reports it
/// to the owner's other computer (ADR-099 D1) — what `approval_list`
/// reports locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PekoApproval {
    /// `apr_…`
    pub id: String,
    /// Who asked: the actor the run acted for.
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_name: Option<String>,
    /// `trusted` / `untrusted`.
    pub trust: String,
    /// The tool and its target (`` `Bash` (command=…) ``).
    pub summary: String,
    /// The policy reviewer's reason it was unclear.
    pub reason: String,
    /// RFC 3339.
    pub created_at: String,
    /// RFC 3339.
    pub expires_at: String,
    /// `owner_task` for a task handed to the owner (ADR-100): the summary
    /// is its whole brief, and it is approved once, never *always*.
    /// Absent for a reviewed call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A runtime that carries one person's side of a DM between two people
/// (ADR-095 D6).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DmRoute {
    pub runtime_id: String,
    /// `user:hub:<account>`.
    pub person: String,
}

/// One person's block decision, as a person's runtimes share them
/// (ADR-095 D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DmBlock {
    /// `user:hub:<account>`.
    pub person: String,
    pub blocked: bool,
    /// RFC 3339.
    pub at: String,
}

/// One of a person's DMs with another person, as another of their
/// runtimes reports it (ADR-095 D5/D6): the pair id, the other person, and
/// every route known for the DM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPersonDm {
    pub channel_id: String,
    /// `user:hub:<account>`.
    pub peer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
    pub routes: Vec<DmRoute>,
}

/// One row of the `initialMembers` list on
/// `TunnelChannelInvite`. `runtime_id: None` means the principal
/// is local to the source runtime (will land in `members.json`'s
/// local array); `Some(runtime_id)` means the principal lives on a
/// peer runtime and the receiver should record a `RemoteMember`
/// row in `members.json`.
///
/// Canonical home is `peko_protocol::channel::InitialMember`
/// (mirrors how `TunnelChannelEvent.event` re-uses
/// `peko_protocol::channel::ChannelEvent`). Defined here as a
/// type alias so the field on `TunnelChannelInvite` reads naturally
/// at the call site (`initial_members: Vec<InitialMember>`).
pub type InitialMember = peko_protocol::channel::InitialMember;

impl TunnelMessage {
    /// Serialize to JSON bytes
    ///
    /// # Errors
    /// Returns error if serialization fails
    pub fn to_bytes(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    /// Deserialize from JSON bytes
    ///
    /// # Errors
    /// Returns error if deserialization fails
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_runtime_hello_roundtrip() {
        let msg = TunnelMessage::RuntimeHello {
            runtime_id: "did:key:z6Mk".to_string(),
            nonce: "abc123".to_string(),
            signature: "sig".to_string(),
            key_statement: None,
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        // Verify camelCase on the wire
        assert!(
            json.contains("\"runtimeId\""),
            "Expected camelCase runtimeId, got: {}",
            json
        );
        assert!(
            json.contains("\"runtime_hello\""),
            "Expected snake_case tag"
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::RuntimeHello {
                runtime_id,
                nonce,
                signature,
                ..
            } => {
                assert_eq!(runtime_id, "did:key:z6Mk");
                assert_eq!(nonce, "abc123");
                assert_eq!(signature, "sig");
            }
            _ => panic!("Expected RuntimeHello"),
        }
    }

    #[test]
    fn test_tunnel_challenge_roundtrip() {
        let msg = TunnelMessage::TunnelChallenge {
            nonce: "cmFuZG9tLW5vbmNlLTMyYg".to_string(),
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"tunnel_challenge\""),
            "Expected tunnel_challenge tag, got: {}",
            json
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::TunnelChallenge { nonce } => {
                assert_eq!(nonce, "cmFuZG9tLW5vbmNlLTMyYg");
            }
            _ => panic!("Expected TunnelChallenge"),
        }
    }

    #[test]
    fn test_tunnel_challenge_ack_roundtrip() {
        let msg = TunnelMessage::TunnelChallengeAck {
            nonce: "nonce-xyz".to_string(),
            signature: "sig-abc".to_string(),
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"tunnel_challenge_ack\""),
            "Expected tunnel_challenge_ack tag, got: {}",
            json
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::TunnelChallengeAck { nonce, signature } => {
                assert_eq!(nonce, "nonce-xyz");
                assert_eq!(signature, "sig-abc");
            }
            _ => panic!("Expected TunnelChallengeAck"),
        }
    }

    #[test]
    fn test_tunnel_ready_roundtrip() {
        let msg = TunnelMessage::TunnelReady {
            heartbeat_interval_secs: 30,
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"heartbeatIntervalSecs\""),
            "Expected camelCase, got: {}",
            json
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::TunnelReady {
                heartbeat_interval_secs,
            } => {
                assert_eq!(heartbeat_interval_secs, 30);
            }
            _ => panic!("Expected TunnelReady"),
        }
    }

    #[test]
    fn test_instance_announce_roundtrip() {
        let mut metadata = serde_json::Map::new();
        metadata.insert(
            "key".to_string(),
            serde_json::Value::String("value".to_string()),
        );
        let msg = TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                registration_id: None,
                local_id: String::new(),
                identity_key: String::new(),
                id: "inst-1".to_string(),
                instance_type: InstanceType::Agent,
                name: "test-agent".to_string(),
                agent_did: Some("did:peko:local:abc123".to_string()),
                bundle_ref: Some("ref".to_string()),
                principal_did: None,
                principal_pop: None,
                owner: None,
                runtime_display_name: Some("Test".to_string()),
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Private,
                capabilities: Some(vec!["c1".to_string()]),
                metadata: Some(metadata),
                avatar: None,
                display_name: None,
                description: None,
                // B5: `runtime_direct_endpoint` and `transport_preference`
                // fields dropped from payload.
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"runtimeDisplayName\""),
            "Expected camelCase, got: {}",
            json
        );
        assert!(
            json.contains("\"bundleRef\""),
            "Expected camelCase, got: {}",
            json
        );
        assert!(
            !json.contains("allowedPrincipals"),
            "retired allowedPrincipals must not be emitted, got: {}",
            json
        );
        assert!(
            !json.contains("transportPreference"),
            "retired transportPreference must not be emitted, got: {}",
            json
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::InstanceAnnounce { payload } => {
                assert_eq!(payload.id, "inst-1");
                assert_eq!(payload.runtime_display_name, Some("Test".to_string()));
            }
            _ => panic!("Expected InstanceAnnounce"),
        }
    }

    #[test]
    fn test_instance_announce_minimal_roundtrip() {
        let msg = TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                registration_id: None,
                local_id: String::new(),
                identity_key: String::new(),
                id: "inst-2".to_string(),
                instance_type: InstanceType::Agent,
                name: "minimal".to_string(),
                agent_did: None,
                bundle_ref: None,
                principal_did: None,
                principal_pop: None,
                owner: None,
                runtime_display_name: None,
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Private,
                capabilities: None,
                metadata: None,
                avatar: None,
                display_name: None,
                description: None,
                // B5: `runtime_direct_endpoint` field dropped from payload.
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(!json.contains("bundleRef"), "None fields should be skipped");
        assert!(
            !json.contains("transportPreference"),
            "retired transport_preference must not be emitted"
        );
        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::InstanceAnnounce { payload } => {
                assert_eq!(payload.bundle_ref, None);
            }
            _ => panic!("Expected InstanceAnnounce"),
        }
    }

    /// Issue #28: `InstanceAnnouncePayload.agent_did` must
    /// (a) round-trip when present, and
    /// (b) be omitted from the serialized wire form when `None`
    ///     (legacy agents, back-compat with pre-#28 PekoHub).
    #[test]
    fn test_instance_announce_agent_did_roundtrip() {
        let msg = TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                registration_id: None,
                local_id: String::new(),
                identity_key: String::new(),
                id: "inst-3".to_string(),
                instance_type: InstanceType::Agent,
                name: "helper".to_string(),
                agent_did: Some("did:peko:local:abc123".to_string()),
                bundle_ref: None,
                principal_did: None,
                principal_pop: None,
                owner: None,
                runtime_display_name: None,
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Private,
                capabilities: None,
                metadata: None,
                avatar: None,
                display_name: None,
                description: None,
                // B5: `runtime_direct_endpoint` field dropped from payload.
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        // The DID serializes to camelCase on the wire.
        assert!(
            json.contains("\"agentDid\":\"did:peko:local:abc123\""),
            "agent_did must serialize as `agentDid` on the wire (camelCase), got: {json}"
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::InstanceAnnounce { payload } => {
                assert_eq!(payload.agent_did.as_deref(), Some("did:peko:local:abc123"));
            }
            _ => panic!("Expected InstanceAnnounce"),
        }
    }

    /// The avatar always goes out: the emoji when set, `null` when not,
    /// so Hub can clear one the owner removed.
    #[test]
    fn instance_announce_always_carries_the_avatar() {
        let announce = |avatar: Option<&str>| {
            let msg = TunnelMessage::InstanceAnnounce {
                payload: InstanceAnnouncePayload {
                    registration_id: None,
                    local_id: String::new(),
                    identity_key: String::new(),
                    id: "inst-avatar".to_string(),
                    instance_type: InstanceType::Principal,
                    name: "remy".to_string(),
                    agent_did: None,
                    bundle_ref: None,
                    principal_did: None,
                    principal_pop: None,
                    owner: None,
                    runtime_display_name: None,
                    status: InstanceStatus::Online,
                    exposure: InstanceExposure::Public,
                    capabilities: None,
                    metadata: None,
                    avatar: avatar.map(str::to_string),
                    display_name: Some("Remy".to_string()),
                    description: None,
                },
            };
            let json: serde_json::Value = serde_json::from_slice(&msg.to_bytes().unwrap()).unwrap();
            assert_eq!(json["payload"]["displayName"], "Remy");
            json["payload"]["avatar"].clone()
        };
        assert_eq!(announce(Some("🦊")), serde_json::json!("🦊"));
        let cleared = announce(None);
        assert!(cleared.is_null());
    }

    /// ADR-058 D4: `InstanceAnnouncePayload.principal_pop` serializes
    /// as `principalPop` when present and is omitted when `None`
    /// (legacy non-`did:key` principals).
    #[test]
    fn test_instance_announce_principal_pop_wire_shape() {
        let msg = TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                registration_id: None,
                local_id: String::new(),
                identity_key: String::new(),
                id: "inst-5".to_string(),
                instance_type: InstanceType::Principal,
                name: "helper".to_string(),
                agent_did: None,
                bundle_ref: None,
                principal_did: Some("did:key:z6MkTestPrincipal".to_string()),
                principal_pop: Some("header.payload.sig".to_string()),
                owner: None,
                runtime_display_name: None,
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Public,
                capabilities: None,
                metadata: None,
                avatar: None,
                display_name: None,
                description: None,
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"principalPop\":\"header.payload.sig\""),
            "principal_pop must serialize as `principalPop` (camelCase), got: {json}"
        );
        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::InstanceAnnounce { payload } => {
                assert_eq!(payload.principal_pop.as_deref(), Some("header.payload.sig"));
            }
            _ => panic!("Expected InstanceAnnounce"),
        }

        // None → the key is absent from the wire form.
        let msg = TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                registration_id: None,
                local_id: String::new(),
                identity_key: String::new(),
                id: "inst-6".to_string(),
                instance_type: InstanceType::Principal,
                name: "legacy".to_string(),
                agent_did: None,
                bundle_ref: None,
                principal_did: Some("did:peko:public:legacy:abc".to_string()),
                principal_pop: None,
                owner: None,
                runtime_display_name: None,
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Public,
                capabilities: None,
                metadata: None,
                avatar: None,
                display_name: None,
                description: None,
            },
        };
        let json = String::from_utf8(msg.to_bytes().unwrap()).unwrap();
        assert!(
            !json.contains("principalPop"),
            "None principal_pop must be omitted from the wire form, got: {json}"
        );
    }

    #[test]
    fn test_instance_announce_omits_agent_did_when_none() {
        // Legacy agent (no DID yet) — the field must be omitted so
        // pre-#28 PekoHub doesn't reject the payload with "unknown
        // field" (camelCase is the wire format; PekoHub uses serde
        // with `deny_unknown_fields` disabled in practice but the
        // skip annotation keeps the contract explicit).
        let msg = TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                registration_id: None,
                local_id: String::new(),
                identity_key: String::new(),
                id: "inst-4".to_string(),
                instance_type: InstanceType::Agent,
                name: "legacy-helper".to_string(),
                agent_did: None,
                bundle_ref: None,
                principal_did: None,
                principal_pop: None,
                owner: None,
                runtime_display_name: None,
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Private,
                capabilities: None,
                metadata: None,
                avatar: None,
                display_name: None,
                description: None,
                // B5: `runtime_direct_endpoint` field dropped from payload.
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            !json.contains("agentDid"),
            "agent_did must be omitted from the wire when None (back-compat); got: {json}"
        );
    }

    #[test]
    fn test_heartbeat_roundtrip() {
        let msg = TunnelMessage::Heartbeat { seq: 42 };
        let bytes = msg.to_bytes().unwrap();
        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::Heartbeat { seq } => assert_eq!(seq, 42),
            _ => panic!("Expected Heartbeat"),
        }
    }

    #[test]
    fn test_disconnect_roundtrip() {
        let msg = TunnelMessage::Disconnect {
            reason: "test".to_string(),
        };
        let bytes = msg.to_bytes().unwrap();
        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::Disconnect { reason } => assert_eq!(reason, "test"),
            _ => panic!("Expected Disconnect"),
        }
    }

    #[test]
    fn test_proxied_request_roundtrip() {
        let msg = TunnelMessage::ProxiedRequest {
            request_id: "req-1".to_string(),
            principal: "agent-1".to_string(),
            payload: vec![1, 2, 3],
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"requestId\""),
            "Expected camelCase, got: {}",
            json
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::ProxiedRequest {
                request_id,
                principal,
                payload,
            } => {
                assert_eq!(request_id, "req-1");
                assert_eq!(principal, "agent-1");
                assert_eq!(payload, vec![1, 2, 3]);
            }
            _ => panic!("Expected ProxiedRequest"),
        }
    }

    #[test]
    fn test_exposure_update_roundtrip() {
        let msg = TunnelMessage::ExposureUpdate {
            payload: ExposureUpdatePayload {
                instance_id: "inst-1".to_string(),
                exposure: InstanceExposure::Public,
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"instanceId\""),
            "Expected camelCase, got: {}",
            json
        );
        assert!(
            !json.contains("allowedPrincipals"),
            "retired allowedPrincipals must not be emitted, got: {}",
            json
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::ExposureUpdate { payload } => {
                assert_eq!(payload.instance_id, "inst-1");
                assert_eq!(payload.exposure, InstanceExposure::Public);
            }
            _ => panic!("Expected ExposureUpdate"),
        }
    }

    #[test]
    fn test_status_update_roundtrip() {
        let msg = TunnelMessage::StatusUpdate {
            payload: StatusUpdatePayload {
                instance_id: "inst-1".to_string(),
                status: InstanceStatus::Busy,
            },
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"instanceId\""),
            "Expected camelCase, got: {}",
            json
        );
        assert!(
            json.contains("\"status\""),
            "Expected status field, got: {}",
            json
        );
        assert!(
            json.contains("\"busy\""),
            "Expected snake_case status value, got: {}",
            json
        );
        assert!(
            json.contains("\"status_update\""),
            "Expected snake_case tag"
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::StatusUpdate { payload } => {
                assert_eq!(payload.instance_id, "inst-1");
                assert_eq!(payload.status, InstanceStatus::Busy);
            }
            _ => panic!("Expected StatusUpdate"),
        }
    }

    /// StreamIteration pin: round-trip the new variant with the
    /// snake_case tag and camelCase fields. PekoHub forwards these
    /// frames unchanged and re-projects them into the SSE
    /// `event: iteration` channel, so any wire-shape change here
    /// would silently break the hub-side relay and the SPA's
    /// iteration-bubble UX.
    #[test]
    fn test_stream_iteration_roundtrip() {
        let msg = TunnelMessage::StreamIteration {
            request_id: "req-stream-1".to_string(),
            iteration: 3,
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            json.contains("\"stream_iteration\""),
            "tag must be snake_case `stream_iteration`, got: {json}"
        );
        assert!(
            json.contains("\"requestId\""),
            "field requestId must be camelCase, got: {json}"
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::StreamIteration {
                request_id,
                iteration,
            } => {
                assert_eq!(request_id, "req-stream-1");
                assert_eq!(iteration, 3);
            }
            other => panic!("Expected StreamIteration, got: {other:?}"),
        }
    }

    /// `TunnelChannelEvent` (peko-channel cross-runtime PR-A commit 2)
    /// round-trips with a `Posted` payload. The wire tag is
    /// `tunnel_channel_event` (snake_case); fields are camelCase.
    /// The nested `event` is the canonical `ChannelEvent` JSON shape
    /// (its own `tag = "kind"` discriminant) — pinning it here also
    /// pins the contract with pekohub's forwarding layer.
    #[test]
    fn test_tunnel_channel_event_roundtrip() {
        let event = peko_protocol::channel::ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: peko_protocol::channel::ChannelId("chan_abcdefgh".to_string()),
            author: "prin_alice".to_string(),
            parent: None,
            text: "hello from A".to_string(),
            at: "2026-08-06T12:00:00Z".to_string(),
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
        let msg = TunnelMessage::TunnelChannelEvent {
            post_from: None,
            post_proof: None,
            request_id: "chan-evt-1".to_string(),
            source_runtime_id: "did:key:zRuntimeA".to_string(),
            recipient_runtime_id: "did:key:zRuntimeB".to_string(),
            source_principal_did: "prin_alice".to_string(),
            channel_id: "chan_abcdefgh".to_string(),
            event,
            signature: "base64url-sig".to_string(),
            author_signature: "base64url-author-sig".to_string(),
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();

        // Wire tag is snake_case.
        assert!(
            json.contains("\"tunnel_channel_event\""),
            "tag must be snake_case `tunnel_channel_event`, got: {json}"
        );
        // Fields are camelCase.
        assert!(
            json.contains("\"requestId\""),
            "field requestId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"sourceRuntimeId\""),
            "field sourceRuntimeId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"recipientRuntimeId\""),
            "field recipientRuntimeId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"sourcePrincipalDid\""),
            "field sourcePrincipalDid must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"channelId\""),
            "field channelId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"authorSignature\""),
            "field authorSignature must be camelCase, got: {json}"
        );
        // The nested event uses its own `kind` discriminant.
        assert!(
            json.contains("\"kind\":\"posted\""),
            "nested ChannelEvent must use its `kind` tag, got: {json}"
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::TunnelChannelEvent {
                request_id,
                source_runtime_id,
                recipient_runtime_id,
                source_principal_did,
                channel_id,
                event,
                signature,
                author_signature,
                ..
            } => {
                assert_eq!(request_id, "chan-evt-1");
                assert_eq!(source_runtime_id, "did:key:zRuntimeA");
                assert_eq!(recipient_runtime_id, "did:key:zRuntimeB");
                assert_eq!(source_principal_did, "prin_alice");
                assert_eq!(channel_id, "chan_abcdefgh");
                assert_eq!(signature, "base64url-sig");
                assert_eq!(author_signature, "base64url-author-sig");
                match event {
                    peko_protocol::channel::ChannelEvent::Posted {
                        channel,
                        author,
                        text,
                        ..
                    } => {
                        assert_eq!(channel.as_str(), "chan_abcdefgh");
                        assert_eq!(author, "prin_alice");
                        assert_eq!(text, "hello from A");
                    }
                    other => panic!("Expected Posted, got: {other:?}"),
                }
            }
            other => panic!("Expected TunnelChannelEvent, got: {other:?}"),
        }
    }

    /// `TunnelChannelInvite` (peko-channel cross-runtime PR-3a
    /// commit 1) round-trips with a two-member `initialMembers`
    /// snapshot — one local to the source runtime, one remote.
    /// Wire tag is `tunnel_channel_invite` (snake_case); fields are
    /// camelCase. Pins the contract with the `sign_channel_invite`
    /// helpers and with pekohub's pure-relay forwarding layer
    /// (mirrors PR-C's `tunnel_channel_event` add).
    #[test]
    fn test_tunnel_channel_invite_roundtrip() {
        let initial_members = vec![
            InitialMember {
                hub_id: None,
                identity_key: None,
                name: None,
                principal_did: "prin_alice".to_string(),
                runtime_id: None,
            },
            InitialMember {
                hub_id: None,
                identity_key: None,
                name: None,
                principal_did: "prin_bob".to_string(),
                runtime_id: Some("did:key:zRuntimeB".to_string()),
            },
        ];
        let msg = TunnelMessage::TunnelChannelInvite {
            request_id: "chan-invite-1".to_string(),
            source_runtime_id: "did:key:zRuntimeA".to_string(),
            recipient_runtime_id: "did:key:zRuntimeB".to_string(),
            source_principal_did: "prin_alice".to_string(),
            channel_id: "chan_abcdefgh".to_string(),
            creator: "prin_alice".to_string(),
            creator_did: "did:peko:principal:alice".to_string(),
            name: "team-chat".to_string(),
            kind: peko_protocol::channel::ConversationKind::Dm,
            initial_members,
            signature: "base64url-sig".to_string(),
            author_signature: "base64url-author-sig".to_string(),
        };
        let bytes = msg.to_bytes().unwrap();
        let json = String::from_utf8(bytes.clone()).unwrap();

        // Wire tag is snake_case.
        assert!(
            json.contains("\"tunnel_channel_invite\""),
            "tag must be snake_case `tunnel_channel_invite`, got: {json}"
        );
        // All flat fields are camelCase.
        assert!(
            json.contains("\"requestId\""),
            "field requestId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"sourceRuntimeId\""),
            "field sourceRuntimeId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"recipientRuntimeId\""),
            "field recipientRuntimeId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"sourcePrincipalDid\""),
            "field sourcePrincipalDid must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"channelId\""),
            "field channelId must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"initialMembers\""),
            "field initialMembers must be camelCase, got: {json}"
        );
        assert!(
            json.contains("\"authorSignature\""),
            "field authorSignature must be camelCase, got: {json}"
        );
        // `runtime_id: None` is skipped on the wire (no null leak).
        assert!(
            !json.contains("\"runtimeId\":null"),
            "runtime_id=None must be skipped (not serialized as null), got: {json}"
        );
        // The present `runtime_id` is camelCase.
        assert!(
            json.contains("\"runtimeId\":\"did:key:zRuntimeB\""),
            "remote member's runtimeId must be camelCase, got: {json}"
        );

        let decoded = TunnelMessage::from_bytes(&bytes).unwrap();
        match decoded {
            TunnelMessage::TunnelChannelInvite {
                request_id,
                source_runtime_id,
                recipient_runtime_id,
                source_principal_did,
                channel_id,
                creator,
                creator_did,
                name,
                kind,
                initial_members: decoded_members,
                signature,
                author_signature,
            } => {
                assert_eq!(request_id, "chan-invite-1");
                assert_eq!(source_runtime_id, "did:key:zRuntimeA");
                assert_eq!(recipient_runtime_id, "did:key:zRuntimeB");
                assert_eq!(source_principal_did, "prin_alice");
                assert_eq!(channel_id, "chan_abcdefgh");
                assert_eq!(creator, "prin_alice");
                assert_eq!(creator_did, "did:peko:principal:alice");
                assert_eq!(name, "team-chat");
                assert_eq!(kind, peko_protocol::channel::ConversationKind::Dm);
                assert_eq!(signature, "base64url-sig");
                assert_eq!(author_signature, "base64url-author-sig");
                assert_eq!(decoded_members.len(), 2);
                assert_eq!(decoded_members[0].principal_did, "prin_alice");
                assert_eq!(decoded_members[0].runtime_id, None);
                assert_eq!(decoded_members[1].principal_did, "prin_bob");
                assert_eq!(
                    decoded_members[1].runtime_id.as_deref(),
                    Some("did:key:zRuntimeB")
                );
            }
            other => panic!("Expected TunnelChannelInvite, got: {other:?}"),
        }
    }
}
