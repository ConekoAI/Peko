//! IPC Packet Types
//!
//! Defines the request/response protocol between CLI and daemon.
//! All packets are serialized with JSON for simplicity (local IPC overhead
//! is negligible; JSON is human-debuggable with netcat/socat).
//!
//! Packet size is limited to ~60KB so a packet fits one datagram or pipe
//! message; the HTTP door carries more (`ResponseSink::max_packet`).
//! Larger payloads are chunked at the application layer.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

// Auth envelope types are `pub use` (not internal `use`) because the CLI
// crate depends on `peko_core::ipc::packet::{AuthCredential, AuthHeader}`
// paths and does not yet depend on `peko-protocol`.
// `MAX_PACKET_SIZE` is internal-use only (the in-tree `if json.len() >
// MAX_PACKET_SIZE` checks at packet serialize time).
use peko_protocol::ipc::MAX_PACKET_SIZE;
pub use peko_protocol::ipc::{AuthCredential, AuthHeader};

/// Authenticated request envelope (ADR-034).
///
/// New clients wrap their `RequestPacket` in this envelope.
/// Old clients send bare `RequestPacket`s, which deserialize with
/// `auth = AuthCredential::None` when parsed as this type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AuthenticatedRequest {
    #[serde(default)]
    pub auth: AuthHeader,
    #[serde(flatten)]
    pub packet: RequestPacket,
}

/// A visitor a local caller sends for (ADR-113 D7): a bridge relaying a
/// customer's message from a chat service, email, or a web form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SendAs {
    /// `visitor:<id>` (or `visitor:local:<id>`): who the message is
    /// from, as the bridge knows them.
    pub actor: String,
    /// Their display name, when the bridge has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a message to one's own peko is about (ADR-155 D3): a
/// conversation, and optionally one message in it. The same shape rides
/// the send and the post it becomes.
pub use peko_protocol::channel::About;

/// What a scheduled message is sent to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduledTarget {
    /// The local user's conversation with the peko `name`, as
    /// `principal_send_stream` sends it.
    Peko { name: String },
    /// The channel `channel`, as `channel_post` posts it.
    Channel { channel: String },
}

/// A message the local user wrote to be sent later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScheduledMessage {
    pub id: String,
    pub target: ScheduledTarget,
    pub text: String,
    /// The engine's own copies of the attached files, as absolute paths;
    /// each file keeps its name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// A configured model to answer with, as on the send it becomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The `msg_id` of the message this one replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub deliver_at: chrono::DateTime<chrono::Utc>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Why the message could not be sent when its time came. A message
    /// with an error waits for `scheduled_send_now` or `scheduled_cancel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// An explicit decision on this computer about a public peko (ADR-159).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HostingChange {
    pub peko_id: uuid::Uuid,
    /// `true` brings the peko into the community (PekoHub must accept);
    /// `false` takes it out.
    pub enabled: bool,
    /// The code of an invite link, to bring a peko into an invite-only
    /// community (ADR-159 D2a).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HostedPeko {
    pub peko_id: uuid::Uuid,
    pub name: String,
    /// Its owner brought it into this community from this computer.
    pub enabled: bool,
    /// PekoHub lists it as a member of this community.
    pub member: bool,
}

/// Request sent from CLI → Daemon
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type")]
pub enum RequestPacket {
    /// Execute an agent message and stream the response — retired in
    /// the principal-as-single-actor migration (audit C4). All chat traffic is now
    /// routed through `PrincipalSend` (one-shot) or
    /// `PrincipalSendStream` (streaming) — both go through
    /// `PrincipalManager::receive` and produce principal-scoped
    /// sessions and audit trails.

    /// Execute a tool synchronously with the calling principal's
    /// identity and session attribution (ADR-061, ADR-066). The synchronous counterpart of
    /// the retired `AsyncSpawn` packet (removed 2026-09-27 with the
    /// dead IPC async-spawn path, ADR-063 (dead IPC path)): same
    /// server-side attribution (the principal is
    /// resolved from `session_key`, its registered catalog is
    /// derived from it server-side — never carried on the wire), but
    /// the handler awaits the result and returns it as
    /// `ResponsePacket::ToolExecuted` instead of a receipt. This is the
    /// callback surface for agent-authored workflow processes
    /// (`sdks/python/peko_workflow`).
    ///
    /// `run_token` (phase 2b, ADR-061 D6): the `PEKO_RUN_TOKEN` a
    /// `Workflow` spawn injected into the calling process. When
    /// present it must validate against the daemon's in-memory
    /// registry AND name this packet's `session_key` / principal —
    /// unknown, expired, or mismatched tokens fail closed. When
    /// absent, the pre-2b local-transport trust applies unchanged.
    #[serde(rename = "execute_tool")]
    ExecuteTool {
        request_id: u64,
        tool_name: String,
        params: serde_json::Value,
        session_key: String,
        workspace: PathBuf,
        /// Optional workflow run token; additive in phase 2b (older
        /// clients never send it, older daemons ignore unknown fields).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_token: Option<String>,
    },

    /// Health check / status ping
    #[serde(rename = "ping")]
    Ping { request_id: u64 },

    /// Request graceful daemon shutdown
    #[serde(rename = "shutdown")]
    Shutdown { request_id: u64, force: bool },

    /// Get system status
    #[serde(rename = "system_status")]
    SystemStatus { request_id: u64 },

    /// Run system doctor
    #[serde(rename = "system_doctor")]
    SystemDoctor { request_id: u64 },

    /// Query the in-memory audit log for events emitted this
    /// session (ADR-046). For historical events that pre-date the
    /// current daemon process, the CLI falls back to reading the
    /// JSONL file directly via `peko audit tail` — the IPC query
    /// only sees the ring buffer. The CLI's `peko audit list`
    /// subcommand is the primary user of this packet.
    #[serde(rename = "audit_query")]
    AuditQuery {
        request_id: u64,
        /// Maximum number of entries to return (newest first). The
        /// daemon's ring buffer is bounded (10k entries); requests
        /// above the cap are clipped by the ring buffer.
        limit: u32,
        /// Optional filter: only return events whose `event_type`
        /// starts with this prefix (e.g. `"cron."`).
        event_type_prefix: Option<String>,
        /// Optional filter: only return events whose `details.principal_name`
        /// matches (or whose caller is a `ActorRef::Principal` with
        /// this id). The `peko audit tail --principal` flag uses this.
        principal: Option<String>,
    },

    // ─── Agent CRUD ─────────────────────────────────────────────────
    // `AgentList` was retired in the principal-as-single-actor migration
    // (audit C1). Use `PrincipalList` / `PrincipalGet` below for the
    // post-migration actor surface.

    // ─── Principal CRUD (post-migration actor surface) ────────────
    /// List all loaded Principals.
    #[serde(rename = "principal_list")]
    PrincipalList { request_id: u64 },

    /// Look up a single Principal by name. Returns `ResponsePacket::PrincipalGet`
    /// on hit, or `ResponsePacket::Error` with `principal_not_found` on miss.
    #[serde(rename = "principal_get")]
    PrincipalGet { request_id: u64, name: String },

    /// Create a new peko (ADR-105). The daemon lays down its folder,
    /// registers it, and schedules its first turn
    /// (`principal::provision`); the caller owns it. `peko create` and
    /// Peko Chat both send this.
    ///
    /// `model_id` is the configured model the principal pins at
    /// creation. It is required: every principal must be created with
    /// a configured model.
    #[serde(rename = "principal_create")]
    PrincipalCreate {
        request_id: u64,
        name: String,
        #[serde(default)]
        description: Option<String>,
        model_id: String,
        /// A seed's TOML text (ADR-060), e.g. downloaded from PekoHub: the
        /// new peko grows from it with a fresh identity, owned by the
        /// caller. `model_id` and `description` override the seed's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seed: Option<String>,
        /// A seed file on this computer, read by the daemon, for a seed
        /// too large to travel in one request. Only an operator caller
        /// may name one; ignored when `seed` is given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seed_path: Option<String>,
        /// Where `seed` came from, as the client says: a file path, or a
        /// PekoHub seed as `pekohub:<owner>/<name>@<version>`. Kept in the
        /// new peko's `seed/origin.toml` and named by the seeds it exports
        /// (ADR-127 D10); nothing about it is checked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seed_from: Option<String>,
        /// The caller showed the seed's setup steps to the person and
        /// they accepted them (ADR-104). A seed that carries setup steps
        /// is refused with `[setup_not_accepted]` and the steps unless
        /// this is true: the new peko runs them on its first turn, as
        /// the owner's OS user.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        accept_setup: bool,
    },

    /// Load (or no-op when already loaded) a principal that exists on
    /// disk into the daemon's in-memory manager. Used by
    /// `peko principal create` when the daemon is already running:
    /// the CLI materializes the workspace locally, then asks the
    /// daemon to pick it up so the cron engine (which enumerates
    /// loaded principals) can drive its genesis jobs without waiting
    /// for a restart. Idempotent.
    #[serde(rename = "principal_reload")]
    PrincipalReload { request_id: u64, name: String },

    /// Update an existing Principal's mutable config. All fields
    /// except `name` are optional; omitted fields keep their current
    /// values. Requires `ManageSettings` permission on the principal.
    #[serde(rename = "principal_update")]
    PrincipalUpdate {
        request_id: u64,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exposure: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preferred_model_id: Option<String>,
        /// An emoji or short monogram; `""` clears it
        /// (`principal::config::validate_avatar`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar: Option<String>,
        /// The name people see (`[identity] display_name`, ADR-142 D7);
        /// `""` goes back to its handle. The peko is told when it changes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },

    /// Remove a Principal and delete its workspace/data. Requires
    /// `ManageSettings` permission on the principal.
    #[serde(rename = "principal_remove")]
    PrincipalRemove { request_id: u64, name: String },

    /// Rename a peko (ADR-142): its folders, `peko.toml` and the name
    /// others see; its ids, conversations and records stay. Only while it
    /// is idle. The owner, on this computer; answered with
    /// `principal_renamed`.
    #[serde(rename = "principal_rename")]
    PrincipalRename {
        request_id: u64,
        name: String,
        new_name: String,
    },

    /// ADR-137 D3: make `image` (standard base64 of a PNG, JPEG or WebP
    /// the owner picked, at most what one packet carries) the peko's own
    /// picture: cropped square, 256×256, encoded again, kept in its
    /// folder and named in `identity.avatar` as `img:<hash>`. Needs
    /// `ManageSettings`, like `principal_update`; answers
    /// `principal_updated`.
    #[serde(rename = "principal_avatar_set")]
    PrincipalAvatarSet {
        request_id: u64,
        name: String,
        image: String,
    },

    /// ADR-137 D7: make a picture from `image` as `principal_avatar_set`
    /// does, without keeping it: the app uploads it to PekoHub as the
    /// person's own picture. Answers `avatar_picture`.
    #[serde(rename = "avatar_prepare")]
    AvatarPrepare { request_id: u64, image: String },

    /// ADR-137 D4: the picture named `hash` (an `img:<hash>` avatar), for
    /// the app to draw. `name` is a peko on this computer; for a peko
    /// elsewhere, `principal_did` is its signing DID and `runtime_id` the
    /// computer hosting it when known, else `hub_id` finds it. `public`
    /// lets PekoHub's copy stand in when its computer can't be reached.
    /// Answers `avatar_picture`, or an error starting `[unavailable]`.
    #[serde(rename = "avatar_get")]
    AvatarGet {
        request_id: u64,
        hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        principal_did: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        public: bool,
    },

    // ─── Model catalog listing ──────────────────────────────────────
    #[serde(rename = "model_list")]
    ModelList { request_id: u64 },

    /// Enumerate credentials in the vault. The optional `namespace`
    /// and `kind` filters restrict the listing; missing filters match
    /// everything. Each row is redacted (no material); see
    /// [`CredentialRow`].
    ///
    /// Replaces the pre-RP3A provider-keyed `CredentialList`. The
    /// desktop's `useCredentialList` (Tauri `credential_list`
    /// command at `peko-desktop/src-tauri/src/commands/settings.rs:301`)
    /// consumes this so Settings → Credentials can paint per-pill
    /// "Key set" indicators and the FirstRunWalkthrough can detect
    /// existing configuration. The CLI `peko credential list` path
    /// reads the vault directly and is unchanged; this handler is
    /// purely the IPC surface.
    #[serde(rename = "credential_list")]
    CredentialList {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_system: Option<bool>,
    },

    /// Fetch the full record for one credential (id, namespace, name,
    /// kind, metadata, timestamps). The `material` field is NOT
    /// included — use [`RequestPacket::CredentialGetMaterial`] for
    /// the secret itself (audit-logged).
    #[serde(rename = "credential_get")]
    CredentialGet { request_id: u64, id: String },

    /// Fetch the secret material for a credential. Audit-logged on
    /// the daemon side because the only legitimate caller is the
    /// "Reveal" UI affordance or the rotation-binding test path.
    #[serde(rename = "credential_get_material")]
    CredentialGetMaterial {
        request_id: u64,
        id: String,
        /// Free-form caller-supplied justification. Logged at INFO
        /// alongside the credential id so an audit trail ties the
        /// reveal back to its purpose.
        reason: String,
    },

    /// Live-ping the model identified by `id` and report whether the
    /// endpoint answered. Replaces the pre-migration `CredentialTest`:
    /// validation now happens at the model level (base URL + wire
    /// format + credential), mirroring
    /// `providers::validator::Validator::test`.
    #[serde(rename = "model_test")]
    ModelTest { request_id: u64, id: String },

    /// Start signing in with ChatGPT so OpenAI models bill a ChatGPT
    /// plan (ADR-115). The engine listens for the browser's return on
    /// its own loopback port and stores the sign-in in vault slot
    /// `llm/<name>` (default `chatgpt`). The reply carries the address
    /// to open; follow with `chatgpt_sign_in_status`.
    #[serde(rename = "chatgpt_sign_in_start")]
    ChatgptSignInStart {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },

    /// How a ChatGPT sign-in is going. `pasted_url` hands it the
    /// address a browser on another computer ended on.
    #[serde(rename = "chatgpt_sign_in_status")]
    ChatgptSignInStatus {
        request_id: u64,
        flow_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pasted_url: Option<String>,
    },

    /// Stop waiting for a ChatGPT sign-in.
    #[serde(rename = "chatgpt_sign_in_cancel")]
    ChatgptSignInCancel { request_id: u64, flow_id: String },

    /// Insert or overwrite a credential at `(namespace, name)` with
    /// the given material. The vault assigns a fresh UUID on insert
    /// and returns it in the reply; on overwrite the existing
    /// credential at the slot is replaced (a new id is generated
    /// unless the caller specifies one — see RP3A follow-up if that
    /// path becomes necessary).
    ///
    /// `kind` is the lowercase snake_case spelling of
    /// [`crate::common::vault::CredentialKind`]. `metadata` is an
    /// optional JSON object holding per-kind extras (OAuth
    /// `refresh_token` / `expires_at`, BasicAuth `username`,
    /// PrivateKey `algorithm`).
    ///
    /// `replace_on` (PR 3 / `feature/model-first-config`): when
    /// supplied, every catalog entry that previously referenced the
    /// credential at `replace_on` is rewritten to point at the new
    /// id before the response is sent. Used by
    /// `peko credential set --replace-on <old-id>` for bulk rotation
    /// of dependents. The response's `rewired_models` field reports
    /// how many entries were rebound.
    #[serde(rename = "credential_set")]
    CredentialSet {
        request_id: u64,
        namespace: String,
        name: String,
        kind: String,
        /// Raw secret string from the caller. Wrapped in
        /// `SecretString` on the handler side before persisting.
        material: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replace_on: Option<String>,
    },

    /// Remove a credential by `id`. Powers the desktop's
    /// `credential_delete` Tauri command; the CLI's
    /// `peko credential delete <id>` writes the vault directly.
    /// Mirrors `Vault::delete_credential`.
    ///
    /// `force` (PR 3 / `feature/model-first-config`): when `false`
    /// (the default), the handler refuses to delete a credential
    /// referenced by one or more configured models and emits
    /// `ResponsePacket::Error` with code `credential_in_use` so the
    /// CLI can show a dependents list. When `true`, every catalog
    /// entry that pointed at this credential is detached (`null`)
    /// before the delete; `broken_references` on the response
    /// reports how many entries were detached. Force-deletes are
    /// audit-logged at WARN.
    #[serde(rename = "credential_delete")]
    CredentialDelete {
        request_id: u64,
        id: String,
        #[serde(default)]
        force: bool,
    },

    // ─── Rotation bindings (RP3A) ───────────────────────────────────
    /// Enumerate every rotation binding currently configured in the
    /// vault. Each binding carries its slot key (`{namespace}:{name}`),
    /// strategy, and ordered list of credential ids.
    #[serde(rename = "binding_list")]
    BindingList { request_id: u64 },

    /// Fetch one binding by slot key. Returns `None` if no binding
    /// exists for the slot.
    #[serde(rename = "binding_get")]
    BindingGet { request_id: u64, key: String },

    /// Insert or overwrite the rotation binding for a `{namespace}:{name}`
    /// slot. `strategy` is one of `round_robin` (today's only honored
    /// strategy), `last_resort`, or `random` (reserved; the resolver
    /// rejects them with a clear error if encountered). `order` is
    /// the ordered list of credential ids.
    #[serde(rename = "binding_set")]
    BindingSet {
        request_id: u64,
        key: String,
        strategy: String,
        order: Vec<String>,
    },

    /// Remove a binding by slot key. Returns `Ok(true)` if a binding
    /// was removed.
    #[serde(rename = "binding_delete")]
    BindingDelete { request_id: u64, key: String },

    /// Re-read the model catalog and the credential vault from
    /// disk. Sent by `peko model {add,remove}` and
    /// `peko credential {set,delete}` so the long-running daemon
    /// observes CLI mutations without a restart.
    #[serde(rename = "model_reload")]
    ModelReload { request_id: u64 },

    /// Legacy preset discovery. Returns an empty preset list (ADR-068).
    #[serde(rename = "model_templates")]
    ModelTemplates { request_id: u64 },

    /// The chat models an endpoint offers, read from the endpoint
    /// itself with the given key, so a model is chosen without knowing
    /// its id. Nothing is stored.
    #[serde(rename = "model_discover")]
    ModelDiscover {
        request_id: u64,
        args: ModelDiscoverArgs,
    },

    /// The providers Peko names (ADR-132): where each is and how it is
    /// paid for. Without `search`, the list shipped with the runtime;
    /// with it, the bundled entries that match, then matching
    /// models.dev entries that name a base URL.
    #[serde(rename = "provider_list")]
    ProviderList {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search: Option<String>,
    },

    /// What is left on a configured model's account (ADR-132 D4): the
    /// rate limits its last reply reported, and the provider's balance
    /// where its entry names one. Nothing is stored.
    #[serde(rename = "model_balance")]
    ModelBalance { request_id: u64, id: String },

    /// Add a model using explicit endpoint settings and optional metadata.
    /// Optionally stores a key in the vault in the same round trip.
    #[serde(rename = "model_add")]
    ModelAdd { request_id: u64, args: ModelAddArgs },

    /// Update an existing model catalog entry. All fields except
    /// `id` are optional; omitted fields keep their current values.
    /// The daemon persists the merged entry to `models.toml` and
    /// returns the updated catalog-summary view.
    #[serde(rename = "model_update")]
    ModelUpdate {
        request_id: u64,
        args: ModelUpdateArgs,
    },

    /// Remove a model from the catalog. Returns `removed: true` if
    /// an entry with this id existed. Idempotent — removing a missing
    /// id is not an error.
    #[serde(rename = "model_remove")]
    ModelRemove { request_id: u64, id: String },

    // ─── Quota (F18) ───────────────────────────────────────────────────
    /// Read the principal's current quota status (used + limits +
    /// window bounds). Unauthenticated: any local caller can query
    /// — the daemon's existing trust model is sufficient for F18;
    /// owner-only authz is a follow-up.
    ///
    /// F20: `is_peer` flips the resolver from `PrincipalManager`
    /// to `PeerRegistry`. The `name` field holds the principal name
    /// (default) or the peer id (when `is_peer` is `true`).
    #[serde(rename = "quota_get")]
    QuotaGet {
        request_id: u64,
        name: String,
        #[serde(default)]
        is_peer: bool,
    },

    /// Replace the principal's `QuotaConfig` (input/output/request
    /// limits + cycle). Persists to `peko.toml` and rebuilds
    /// the meter so the new limits take effect on the next call.
    ///
    /// F20: `is_peer` flips the resolver to `PeerRegistry` (writes
    /// `peer.toml` in the peer's directory).
    #[serde(rename = "quota_set")]
    QuotaSet {
        request_id: u64,
        name: String,
        #[serde(default)]
        is_peer: bool,
        config: peko_quota::QuotaConfig,
    },

    /// Force-reset the principal's quota meter to a fresh window
    /// without touching the config. Useful for ops/tests.
    ///
    /// F20: `is_peer` flips the resolver to `PeerRegistry`.
    #[serde(rename = "quota_reset")]
    QuotaReset {
        request_id: u64,
        name: String,
        #[serde(default)]
        is_peer: bool,
    },

    // ─── Usage record (ADR-141) ─────────────────────────────────────
    /// Sum this computer's usage record (ADR-141 D3): every model call
    /// its pekos made from `from` to `to` (days, `YYYY-MM-DD`, both
    /// included, cut in `tz`, an IANA name; UTC when absent), grouped by
    /// up to two of `day`, `model`, `provider`, `peko`, `who`, `actor`,
    /// `conversation`, `origin`. `peko` (a name or id) and `model` (a
    /// configured model id) narrow it. Local callers only.
    #[serde(rename = "usage_report")]
    UsageReport {
        request_id: u64,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        by: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peko: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },

    // ─── Extension CRUD (ADR-030 Tier 1) ────────────────────────────
    // Removed in Phase 5 (ADR-047 §2.1): the entire extension IPC
    // surface (`ExtensionList` / `ExtensionInstall` / `ExtensionUninstall`
    // / `ExtensionValidate` / `ExtensionDebug` / `ExtensionInfo` /
    // `ExtensionExport` / `ExtensionBundle`) is gone — extensions are
    // workspace-resident and have no on-disk store, no packager, no
    // runtime lifecycle. Workspace plugins are discovered by the
    // principal's catalog builder instead.
    #[serde(rename = "system_clean")]
    SystemClean {
        request_id: u64,
        scope: Option<String>,
    },

    // ── Runtime (ADR-032) ──
    #[serde(rename = "runtime_id")]
    RuntimeId { request_id: u64 },
    #[serde(rename = "runtime_info")]
    RuntimeInfo { request_id: u64 },

    /// Register this runtime and its local user with PekoHub (ADR-081
    /// D2/D3) under the account `token` signs in as — an OAuth access token
    /// (pekohub ADR-007) or an API key — then connect the tunnel. Local
    /// callers only. Answered with `RuntimeRegistered`.
    #[serde(rename = "runtime_register")]
    RuntimeRegister {
        request_id: u64,
        /// The Hub API origin (`https://api.pekohub.ai`).
        hub: String,
        token: String,
    },
    /// Remove this runtime's PekoHub registration and close the tunnel.
    /// Local callers only. Answered with `Done`. The person's
    /// conversations with remote pekos are deleted here (ADR-091 D5); with
    /// posts in them still unsent, refused unless `discard_unsent`.
    #[serde(rename = "runtime_unregister")]
    RuntimeUnregister {
        request_id: u64,
        token: String,
        #[serde(default)]
        discard_unsent: bool,
    },

    /// ADR-152 D3/D8: remove this computer from its person's account in
    /// one action: off their device list, its pekos local-only, off
    /// PekoHub, and the sign-in forgotten here. Works when PekoHub has
    /// already forgotten the computer. `token` signs the PekoHub request
    /// when one is still needed (this computer is the list's last device).
    /// Local callers only. Answered with `ComputerRemoved`; with posts
    /// still unsent, refused unless `discard_unsent`.
    #[serde(rename = "computer_remove")]
    ComputerRemove {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default)]
        discard_unsent: bool,
    },

    /// ADR-151 D2: sign this Peko folder in to PekoHub as the account
    /// `token` belongs to. The folder must be local or already that
    /// account's (D1); a local folder with pekos is answered
    /// `needs_decision` until `bring` says they come along (D5). The
    /// computer registers, then ends on the account's device list: as its
    /// first device (`signed_in`), or waiting for a code from a device
    /// already on it (`needs_code`, then `account_sign_in_code`). `bundle`
    /// is the sign-in as the app got it (the JSON with `access_token`,
    /// `refresh_token`, `expires_at`, `hub`); the engine keeps it in the
    /// folder's vault once signed in. Local callers only. Answered with
    /// `AccountSignInState`.
    #[serde(rename = "account_sign_in")]
    AccountSignIn {
        request_id: u64,
        /// The Hub API origin (`https://api.pekohub.ai`).
        hub: String,
        token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bundle: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bring: bool,
    },
    /// ADR-151 D2: finish a sign-in that waits for a code (ADR-111 D3).
    /// Answered with `AccountSignInState`; a wrong code is an `Error` and
    /// the sign-in still waits.
    #[serde(rename = "account_sign_in_code")]
    AccountSignInCode { request_id: u64, code: String },
    /// ADR-151 D3: finish a sign-in that waits with the account's recovery
    /// key instead of a code. Answered with `AccountSignInState`; a key
    /// that is not the account's is an `Error` and the sign-in still waits.
    #[serde(rename = "account_sign_in_recovery")]
    AccountSignInRecovery { request_id: u64, key: String },
    /// ADR-151 D2: stop a sign-in that waits for a code. A folder that was
    /// local is local again: its registration is undone. Answered with
    /// `Done`.
    #[serde(rename = "account_sign_in_cancel")]
    AccountSignInCancel { request_id: u64 },
    /// ADR-153: a sign-in answered `needs_approval` waits here for a device
    /// already on the list to add this computer. Answers within about
    /// twenty seconds with `AccountSignInState`: `signed_in` once it is
    /// on the list, else `needs_approval` again (with `ended` when the ask
    /// is over: declined, a number that didn't match, expired). `again`
    /// asks anew, with a new number.
    /// ADR-151 §8 R2: a sign-in that waits for approval starts the
    /// account's devices over instead, with this computer as the first, a
    /// week from now unless one of them stops it. Answered with
    /// `AccountSignInState` `starting_over` (with `due_at`).
    #[serde(rename = "account_sign_in_start_over")]
    AccountSignInStartOver { request_id: u64 },
    #[serde(rename = "account_sign_in_wait")]
    AccountSignInWait {
        request_id: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        again: bool,
    },
    /// ADR-151 D7: sign this folder's person out. The computer stays on
    /// their device list and the folder stays theirs; its pekos pause and
    /// the tunnel closes until they sign in again. Answered with `Done`.
    #[serde(rename = "account_sign_out")]
    AccountSignOut { request_id: u64 },

    /// Set what this computer's person is called (ADR-124): 1 to 64
    /// characters, without control characters. Signed in to PekoHub, the
    /// Hub takes it first (and may refuse it) and every conversation of
    /// theirs follows; signed out, it stays on this computer until they
    /// sign in. Local callers only. Answered with `Done`; `tunnel_status`
    /// then reports it as `person_name`.
    #[serde(rename = "person_name_set")]
    PersonNameSet { request_id: u64, name: String },

    /// Set the bio and picture of this computer's person's profile here
    /// (signed in, the app edits their PekoHub profile instead). `bio`
    /// (at most 300 characters, lines kept; `""` clears it) and `avatar`
    /// (a garden preset, `img:<hash>` of their own picture kept here, or
    /// `""` for the preset picked for them at random); an absent field is
    /// left as it is. Local callers only. Answered with `Done`;
    /// `tunnel_status` then reports them.
    #[serde(rename = "person_profile_set")]
    PersonProfileSet {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bio: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar: Option<String>,
    },

    /// Make `image` (standard base64) this computer's person's own picture
    /// here, made as a peko's is (ADR-137). Local callers only. Answered
    /// with `Done`; `tunnel_status` then reports it as `person_avatar`.
    #[serde(rename = "person_avatar_set")]
    PersonAvatarSet { request_id: u64, image: String },

    /// Publish a seed on PekoHub as this computer's person (ADR-127 D10):
    /// the seed is theirs, under their handle, exactly as if they had
    /// published it on the website. The engine reads `path` (and
    /// `readme_path`), absolute files on this computer, and signs the
    /// request with this computer's key, which PekoHub takes for the
    /// person it is registered to. Refused when this computer is not
    /// signed in. Local callers only. Answered with `SeedPublished`.
    #[serde(rename = "seed_publish")]
    SeedPublish {
        request_id: u64,
        path: String,
        /// Like `1.0.0`; a published version never changes.
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readme_path: Option<String>,
    },

    /// Static pages (ADR-162). Local terminal only. Omit confirm for a
    /// review, then repeat with its digest to authorize that exact release.
    #[serde(rename = "page_preview")]
    PagePreview {
        request_id: u64,
        path: String,
        #[serde(default)]
        spa: bool,
    },
    #[serde(rename = "page_history")]
    PageHistory { request_id: u64, address: String },
    #[serde(rename = "page_restore")]
    PageRestore {
        request_id: u64,
        address: String,
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },
    #[serde(rename = "page_publish")]
    PagePublish {
        request_id: u64,
        #[serde(default)]
        spa: bool,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slug: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },
    #[serde(rename = "page_list")]
    PageList { request_id: u64 },
    #[serde(rename = "page_remove")]
    PageRemove {
        request_id: u64,
        address: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },

    // ── Tunnel (ADR-035) ──
    #[serde(rename = "tunnel_stop")]
    TunnelStop { request_id: u64 },
    #[serde(rename = "tunnel_status")]
    TunnelStatus { request_id: u64 },

    /// Comprehensive daemon status (issue #8). Returns uptime, version, and
    /// tunnel health snapshot. Used by `peko daemon status --json`.
    #[serde(rename = "status")]
    Status { request_id: u64 },

    // ── Instance status ──
    #[serde(rename = "instance_set_status")]
    InstanceSetStatus {
        request_id: u64,
        agent_name: String,
        status: String,
    },
    #[serde(rename = "instance_set_exposure")]
    InstanceSetExposure {
        request_id: u64,
        agent_name: String,
        exposure: String,
    },

    // ── Auth management (ADR-034) ──
    #[serde(rename = "auth_api_key_create")]
    AuthApiKeyCreate {
        request_id: u64,
        name: String,
        scopes: Vec<String>,
    },
    #[serde(rename = "auth_api_key_list")]
    AuthApiKeyList { request_id: u64 },
    #[serde(rename = "auth_api_key_revoke")]
    AuthApiKeyRevoke { request_id: u64, key_id: String },
    #[serde(rename = "auth_status")]
    AuthStatus { request_id: u64 },

    // ── Ownership and Permission (ADR-039) ──
    //
    // Grant/revoke packets carry a single `subject: ActorRef`.
    // The legacy `(subject_id, subject_type)` wire fields from ADR-033
    // were dropped in issue #30.
    // ── Principal operations ─────────────────────────────────────────
    /// Non-streaming principal send. Returns a single `PrincipalSent`
    /// response with the root agent's final answer.
    ///
    /// ADR-057: the sender's identity is derived server-side from the
    /// connection (`CallerContext::attribution_subject`) — no `user`
    /// field on the wire.
    #[serde(rename = "principal_send")]
    PrincipalSend {
        request_id: u64,
        name: String,
        message: String,
        /// Per-message configured model override (e.g. `peko send --model ...`).
        #[serde(default)]
        override_model: Option<String>,
        /// ADR-088: absolute paths of files to attach, or `upload:<id>`
        /// for a file sent in over HTTP (ADR-121 D5). The engine reads
        /// them itself, so only the local operator (or an `owner` key)
        /// may attach.
        #[serde(default)]
        attachments: Vec<String>,
        /// ADR-113 D7: the visitor this message is from, vouched for by
        /// a caller with the owner's authority. Absent for the caller's
        /// own message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_as: Option<SendAs>,
        /// ADR-114 D1: the message answers the questions of the post
        /// `answers.to`; `message` is their readable text and must not be
        /// empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<peko_protocol::channel::Answers>,
        /// ADR-126 D6: the `msg_id` of the post in the DM this message
        /// replies to. The turn reads the start of that message with it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        /// ADR-155 D3: what this message is about: a conversation the
        /// sender is a member of, and optionally one message in it. With
        /// `msg_id` the turn is shown that message (author, time, text,
        /// from this computer's copy); without, which conversation the
        /// owner has open (id, kind, name, who is in it, whether the peko
        /// is a member or sits in). The post records it. Only the owner's
        /// own message may carry it; a conversation the owner is not in,
        /// or a message this computer does not hold, is an error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<About>,
    },

    /// Streaming principal send. The daemon emits a sequence of
    /// `PrincipalSentChunk` deltas as the root agent agent's response
    /// unfolds, followed by exactly one `PrincipalSentDone` carrying
    /// the full final answer (identical content to what
    /// `PrincipalSend` would have returned). Wire-compatible with the
    /// `principal_send` request shape so the desktop Chat can opt in
    /// to streaming without changing the root agent's behavior.
    #[serde(rename = "principal_send_stream")]
    PrincipalSendStream {
        request_id: u64,
        name: String,
        message: String,
        /// Per-message configured model override (e.g. `peko send --model ...`).
        #[serde(default)]
        override_model: Option<String>,
        /// ADR-088: absolute paths of files to attach, or `upload:<id>`
        /// for a file sent in over HTTP (ADR-121 D5). The engine reads
        /// them itself, so only the local operator (or an `owner` key)
        /// may attach.
        #[serde(default)]
        attachments: Vec<String>,
        /// ADR-113 D7: the visitor this message is from, vouched for by
        /// a caller with the owner's authority. Absent for the caller's
        /// own message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_as: Option<SendAs>,
        /// ADR-114 D1: the message answers the questions of the post
        /// `answers.to`; `message` is their readable text and must not be
        /// empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<peko_protocol::channel::Answers>,
        /// ADR-126 D6: the `msg_id` of the post in the DM this message
        /// replies to. The turn reads the start of that message with it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        /// ADR-155 D3: what this message is about: a conversation the
        /// sender is a member of, and optionally one message in it. With
        /// `msg_id` the turn is shown that message (author, time, text,
        /// from this computer's copy); without, which conversation the
        /// owner has open (id, kind, name, who is in it, whether the peko
        /// is a member or sits in). The post records it. Only the owner's
        /// own message may carry it; a conversation the owner is not in,
        /// or a message this computer does not hold, is an error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<About>,
    },

    /// Soft-stop the run bound to a (principal, peer) thread.
    ///
    /// The stop complement to `PrincipalSend`/`PrincipalSendStream`:
    /// the server resolves the peer's child session, fires the run's
    /// cancel token (the agentic loop exits at the next iteration
    /// boundary), posts a `⏹ stopped by user` marker to the peer's DM
    /// channel, and leaves a stop-context note in the session inbox
    /// for the next run. `peer: None` means the principal's owner
    /// thread. The server enforces the same privacy rule as
    /// `PrincipalLog` (`caller == peer || caller == principal.owner`).
    /// Idempotent: no in-flight run ⇒ `Done { success: false,
    /// error: "no running turn…" }` so the CLI can print a notice and
    /// exit 0.
    #[serde(rename = "principal_stop")]
    PrincipalStop {
        request_id: u64,
        name: String,
        /// None means "the principal's owner" (default thread).
        peer: Option<peko_auth::ActorRef>,
        /// Stop the turn in the peko's main session instead of a
        /// conversation (ADR-104 D5): its first-turn setup, its
        /// keepalive, or scheduled work. Owner only; `peer` is ignored.
        /// A stopped first turn is over: it is not run again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        main: bool,
    },

    /// The approval requests waiting for a principal's owner (ADR-078 D7).
    /// Owner (or operator) only.
    #[serde(rename = "approval_list")]
    ApprovalList { request_id: u64, name: String },

    /// How a peko's first turn is going (ADR-104 D4): whether it is
    /// still setting itself up, what it has done so far, and its setup
    /// report once written. Owner (or operator) only.
    #[serde(rename = "principal_setup_status")]
    PrincipalSetupStatus { request_id: u64, name: String },

    /// Run a peko's setup steps again (ADR-106): a setup turn that
    /// checks each step and carries out the ones that do not work yet.
    /// For a peko whose first turn failed and is not scheduled, that
    /// first turn runs again instead. Owner (or operator) only. Answers
    /// `done`; `success: false` when the peko lists no steps, a setup
    /// turn is already scheduled, or its first turn is still to run.
    #[serde(rename = "principal_setup_run")]
    PrincipalSetupRun { request_id: u64, name: String },

    /// The owner's decision on approval request `id`: approve (with
    /// `always`, also add an always-allow rule to `POLICY.md`) or deny.
    /// The owner's own action — the desktop's buttons, `peko approve` /
    /// `peko deny` — never a message a model reads. Owner (or operator)
    /// only.
    #[serde(rename = "approval_decide")]
    ApprovalDecide {
        request_id: u64,
        name: String,
        id: String,
        approve: bool,
        #[serde(default)]
        always: bool,
    },

    /// A peko's secrets and the secret requests waiting for its owner
    /// (ADR-116 D3): names only, never values. Owner only, local callers
    /// only. Answered with `SecretList`.
    #[serde(rename = "secret_list")]
    SecretList { request_id: u64, name: String },

    /// The owner's value for secret request `id` (a `sec_…` id, or the
    /// name of a waiting request), or for a new peko secret named `id`
    /// when none waits (ADR-116 D3). The value goes to the vault and is
    /// in no response. Owner only, local callers only. Answered with
    /// `SecretDone`.
    #[serde(rename = "secret_provide")]
    SecretProvide {
        request_id: u64,
        name: String,
        id: String,
        value: SecretText,
    },

    /// The owner declines secret request `id`. Owner only, local callers
    /// only. Answered with `SecretDone`.
    #[serde(rename = "secret_decline")]
    SecretDecline {
        request_id: u64,
        name: String,
        id: String,
    },

    /// Remove peko secret `secret`. Owner only, local callers only.
    /// Answered with `SecretDone`.
    #[serde(rename = "secret_delete")]
    SecretDelete {
        request_id: u64,
        name: String,
        secret: String,
    },

    /// One thing a viewer asks of a peko's browser (ADR-119 D4–D6):
    /// `state`, `frame`, `control`, `input`, `open`, `stop`, `show`,
    /// `sign_in`, `sign_in_done`, `share` for peko `name`; or, with no
    /// peko, `status` (is there a browser to start, and how it is
    /// shared), `install` (download the runtime's own), and `show`,
    /// `sign_in`, `sign_in_done`, `keep_site` for the shared one
    /// (ADR-163). Owner only, local callers only. Answered with
    /// `BrowserResult`.
    #[serde(rename = "browser")]
    Browser {
        request_id: u64,
        #[serde(default)]
        name: String,
        verb: String,
        #[serde(default)]
        args: serde_json::Value,
    },

    /// Whether a peko is using this computer's screen, doing what, and
    /// whether the owner's hand paused it (ADR-123 D5), with the
    /// system's grants. Peko Chat asks while it runs, to show its
    /// indicator. Local callers only. Answered with `ComputerResult`.
    #[serde(rename = "computer_state")]
    ComputerState { request_id: u64 },

    /// **Let it continue** (ADR-123 D2): lift the pause the owner's input
    /// put on the run using the screen, and wake its session. Local
    /// callers only. Answered with `ComputerResult`.
    #[serde(rename = "computer_resume")]
    ComputerResume { request_id: u64 },

    /// **Stop** (ADR-123 D5): end the run using the screen, wherever it
    /// runs (a conversation, cron, the keepalive). Local callers only.
    /// Answered with `ComputerResult`.
    #[serde(rename = "computer_stop")]
    ComputerStop { request_id: u64 },

    /// Ask the system for the grants `Computer` needs (ADR-123 D5): on
    /// macOS, opens the Screen Recording and Accessibility prompts for the
    /// app that started the engine. Local callers only. Answered with
    /// `ComputerResult`.
    #[serde(rename = "computer_setup")]
    ComputerSetup { request_id: u64 },

    /// Recent turns of a peko that changed files, newest first (ADR-117):
    /// those in `channel` when given, or with `dm`, in the DM of `peer`
    /// (the caller when absent) as `principal_log` resolves it. Owner
    /// only, local callers only. Answered with `TurnChanges`.
    #[serde(rename = "turn_changes")]
    TurnChanges {
        request_id: u64,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dm: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer: Option<peko_auth::ActorRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },

    /// Undo turn `turn`'s file changes (ADR-117 D3). Owner only, local
    /// callers only. Answered with `TurnUndone`.
    #[serde(rename = "turn_undo")]
    TurnUndo {
        request_id: u64,
        name: String,
        turn: String,
    },

    /// Read a peer's conversation thread with a Principal.
    ///
    /// This is the read complement to `PrincipalSend`. There is no
    /// `peko session` CLI command (ADR-042): peers only ever see their
    /// own thread, the owner sees their own by default, and any
    /// other-thread read by the owner requires `peer` to be set
    /// explicitly. The server enforces the privacy check (`caller ==
    /// peer || caller == principal.owner`) plus the principal's `Chat`
    /// grant before returning anything.
    #[serde(rename = "principal_log")]
    PrincipalLog {
        request_id: u64,
        name: String,
        /// None means "the principal's owner" (default view).
        peer: Option<peko_auth::ActorRef>,
        /// Cap on number of messages returned (default 50, max 1000).
        limit: Option<usize>,
        /// Only messages newer than `now() - since_secs` are returned.
        since_secs: Option<u64>,
        /// Opaque pagination cursor from a previous `PrincipalLog`
        /// response's `next_cursor`. `None` reads the latest page.
        /// Malformed cursors and cursors bound to another thread are
        /// rejected with `bad_cursor`.
        #[serde(default)]
        cursor: Option<String>,
        /// Optional case-insensitive substring filter on message text.
        /// Applied while paging (the daemon keeps walking older pages
        /// until the page fills or the log is exhausted).
        #[serde(default)]
        query: Option<String>,
        /// Optional exact author filter (the raw channel-log author —
        /// a peer ActorRef wire form or the principal's id).
        #[serde(default)]
        author: Option<String>,
    },

    /// What a peko's visitors reach (ADR-113), for a sharing screen:
    /// `[visitors]` and each person's own section of its `ACCESS.toml`,
    /// the MCP servers it has, and the people it has talked with. Owner
    /// only. Answered with `PrincipalAccess`.
    #[serde(rename = "principal_access_get")]
    PrincipalAccessGet { request_id: u64, name: String },

    /// Replace what visitors reach: `visitors` for everyone, and
    /// `people` as everyone with rules of their own (one left out goes
    /// back to `visitors`). The file keeps its comments and what these
    /// rules cannot say (`unshown` in the answer); nothing is written
    /// unless the result is valid. With the `revision` of the answer
    /// these rules were changed from, a save on rules that are no longer
    /// in force is refused (`[access_changed]`) and nothing is written;
    /// without it, the save replaces whatever is there. Owner only.
    /// Answered with `PrincipalAccess` as the file now is.
    #[serde(rename = "principal_access_set")]
    PrincipalAccessSet {
        request_id: u64,
        name: String,
        visitors: crate::security::access::Shared,
        #[serde(default)]
        people: Vec<AccessPerson>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    /// Follow everything a peko posts in its one-to-one conversations
    /// (owner only): one `PrincipalSentAppended` per post, naming whom it
    /// went to, with `Heartbeat` ticks between. For a script that
    /// relays a peko's conversations to another service, so a message
    /// the peko sends later (after its owner approves a request, say)
    /// reaches the person too. `since` (RFC 3339) first replays the
    /// peko's posts newer than it, oldest first; without it the stream
    /// starts now. No `Done`: it ends when the client goes away.
    #[serde(rename = "principal_sent_watch")]
    PrincipalSentWatch {
        request_id: u64,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },

    /// Watch a peer's conversation thread with a Principal: replay
    /// `Posted` events newer than `since_cursor`, then stream new
    /// messages live.
    ///
    /// The privacy-checked sibling of `ChannelEventsWatch` (ADR-042):
    /// the server resolves `(name, peer)` to the peer's DM channel and
    /// enforces the same rule as `PrincipalLog` (`caller == peer ||
    /// caller == principal.owner`, plus the `Chat` grant). The
    /// response is a stream of `PrincipalLogAppended` packets
    /// interleaved with `Heartbeat` ticks (every
    /// `HEARTBEAT_INTERVAL_SECS`) so a quiet thread never trips the
    /// client's per-packet idle timeout. No `Done` on close — the
    /// stream ends when the client disconnects or the daemon shuts
    /// down.
    ///
    /// `since_cursor` reuses the log command's line-number cursor:
    /// only rows with line number greater than the cursor replay.
    /// `None` replays the whole thread.
    #[serde(rename = "principal_log_watch")]
    PrincipalLogWatch {
        request_id: u64,
        name: String,
        /// None means "the principal's owner" (default thread).
        peer: Option<peko_auth::ActorRef>,
        /// Replay seed — rows strictly newer than this line-number
        /// cursor. `None` replays from the start.
        #[serde(default)]
        since_cursor: Option<String>,
    },
    #[serde(rename = "principal_export")]
    PrincipalExport {
        request_id: u64,
        name: String,
        output: Option<String>,
        // ADR-056: exports are always full-existence snapshots. The
        // legacy `include_sessions` / `full_snapshot` /
        // `with_extensions` wire fields are gone; unknown fields from
        // older CLIs are ignored by serde.
    },

    #[serde(rename = "principal_import")]
    PrincipalImport {
        request_id: u64,
        file_path: String,
        name: Option<String>,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        expected_manifest_checksum: Option<String>,
        /// Import as a new actor: fresh keys, DID, actor key and local ID
        /// (ADR-081 D6 step 1).
        #[serde(default)]
        rotate_keys: bool,
    },

    /// Preview a `.peko` package before importing it.
    #[serde(rename = "principal_import_preview")]
    PrincipalImportPreview {
        request_id: u64,
        file_path: String,
        name: Option<String>,
        #[serde(default)]
        force: bool,
        /// Without it, a snapshot of an actor hosted here is refused at
        /// preview, before the inventory is shown.
        #[serde(default)]
        rotate_keys: bool,
    },

    #[serde(rename = "principal_grant_permission")]
    PrincipalGrantPermission {
        request_id: u64,
        name: String,
        subject: peko_auth::ActorRef,
        permission: peko_auth::ownership::Permission,
    },

    /// Transfer a principal to a new owner (ADR-081 D4). Only the current
    /// owner may transfer; an online principal's new owner must be a Hub
    /// actor.
    #[serde(rename = "principal_transfer")]
    PrincipalTransfer {
        request_id: u64,
        name: String,
        owner: peko_auth::ActorRef,
    },

    #[serde(rename = "principal_revoke_permission")]
    PrincipalRevokePermission {
        request_id: u64,
        name: String,
        subject: peko_auth::ActorRef,
        permission: peko_auth::ownership::Permission,
    },

    /// Set the live status of a Principal's tunnel instance. Persisted to
    /// `peko.toml` so the change survives daemon restart. Delegates
    /// to `TunnelDispatcher::set_instance_status` to publish a
    /// `status_update` to the hub.
    #[serde(rename = "principal_set_status")]
    PrincipalSetStatus {
        request_id: u64,
        name: String,
        /// One of: "online", "offline", "busy", "error".
        status: String,
    },

    /// Set the exposure of a Principal's tunnel instance. Persisted to
    /// `peko.toml` so the change survives daemon restart. Delegates
    /// to `TunnelDispatcher::set_instance_exposure` to publish an
    /// `exposure_update` to the hub.
    #[serde(rename = "principal_register")]
    PrincipalRegister {
        request_id: u64,
        name: String,
        /// One of: "local_only", "private", "public".
        exposure: String,
    },

    #[serde(rename = "principal_permissions")]
    PrincipalPermissions { request_id: u64, name: String },

    /// PR #11: mint an invite token for this principal. The caller
    /// supplies the desired `scope` (one or more `Permission` values)
    /// and the TTL in seconds. The runtime returns the encoded token
    /// plus its claims so the CLI/desktop can render the share URL.
    #[serde(rename = "principal_mint_invite")]
    PrincipalMintInvite {
        request_id: u64,
        name: String,
        scope: Vec<peko_auth::ownership::Permission>,
        ttl_secs: u64,
    },

    /// PR #11: revoke an invite token by `jti`. Idempotent — revoking
    /// an unknown `jti` is a no-op (returns success).
    #[serde(rename = "principal_revoke_invite")]
    PrincipalRevokeInvite {
        request_id: u64,
        name: String,
        jti: String,
    },

    // ─── PR-2c: channel IPC variants ─────────────────────────────
    //
    // The seven variants below mirror `peko_channel::cli_handlers`
    // (the pure-port CLI router). PR-3 may add a Shared-tier
    // `ChannelCreateShared` variant; PR-2 ships Runtime-tier only.
    //
    // Wire shape mirrors the `cli_handlers` request structs. Where
    // the handler takes a `PrincipalId`, the wire carries the
    // principal's display name (the daemon resolves it back to a
    // `PrincipalId` via `ChannelHost::principal_manager`).
    /// Create a new group channel owned by `creator_name` (DMs are
    /// opened by `ChannelSend`, ADR-082).
    ///
    /// ADR-150 D1: without `creator_name` (absent or empty) the group is
    /// created by, and belongs to, the person calling: this computer's
    /// local user, with no peko in it. Local callers only.
    ///
    /// `id` (ADR-049 Phase 2, D5) is the optional explicit channel id
    /// (e.g. `group:<slug>`), validated by the handler via
    /// `ChannelId::parse`. Serde-defaulted so pre-Phase-2 clients
    /// decode as `None` (the store mints a fresh `chan_<8 base36>`).
    #[serde(rename = "channel_create")]
    ChannelCreate {
        request_id: u64,
        #[serde(default)]
        creator_name: String,
        name: String,
        #[serde(default)]
        id: Option<String>,
    },

    /// Add `invitee_name` to `channel` (invited by `inviter_name`).
    ///
    /// ADR-150 D1: without `inviter_name` (absent or empty) the person
    /// calling invites, as the group's owner (local callers
    /// only). `invitee_name` is a peko's name, a peko elsewhere
    /// (`peko:hub:<id>`), or a person by PekoHub account
    /// (`user:hub:<account>`).
    #[serde(rename = "channel_invite")]
    ChannelInvite {
        request_id: u64,
        channel: String,
        #[serde(default)]
        inviter_name: String,
        invitee_name: String,
    },

    /// Post a message to `channel` from `sender_name`. `parent` is
    /// the optional task_id of the message being replied to.
    ///
    /// ADR-057: user identities are never carried on the wire. The
    /// caller's own attribution identity is derived server-side from
    /// the connection (`CallerContext::attribution_subject`).
    /// `sender_name` is `None` ("speak as my own identity") or a
    /// principal name — a runtime-hosted actor operated by the
    /// caller. A `user:<id>` sender is refused with `[forbidden]`.
    #[serde(rename = "channel_post")]
    ChannelPost {
        request_id: u64,
        channel: String,
        #[serde(default)]
        sender_name: Option<String>,
        text: String,
        parent: Option<String>,
        /// ADR-094: files to send with the post, as absolute paths on
        /// this host; only the local user may attach. Each is copied into
        /// the channel's file store; in a conversation with anyone on
        /// another runtime or the Hub the bytes cross PekoHub, at most
        /// 10 MB a file and 25 MB a message.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
        /// ADR-097 D2: a configured model of the peko's host to answer
        /// this post with, recorded on the post (`Posted.model`). Only the
        /// local user may set it; the host honours it only for the peko's
        /// owner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// ADR-114 D1, D5: the post answers the questions of the post
        /// `answers.to` (a root post: `parent` is refused with it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<peko_protocol::channel::Answers>,
        /// ADR-126 D6: the `msg_id` of the post this replies to, in place
        /// of the line-number `parent`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        /// ADR-126 D1: an emoji reaction on the post `react.to` instead
        /// of a message; `text` and `parent` are ignored with it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        react: Option<peko_protocol::channel::ReactOp>,
    },

    /// List events for `channel` since `since` (None = from start).
    ///
    /// ADR-057: the reader's identity is derived server-side from the
    /// connection (`CallerContext::attribution_subject`) — local and
    /// pekohub JWT callers are always membership-gated as themselves;
    /// API-key callers carry no user identity and stay ungated
    /// (matching their previous no-requester posture).
    #[serde(rename = "channel_peek")]
    ChannelPeek {
        request_id: u64,
        channel: String,
        since: Option<String>,
        /// Tail-read mode: return the newest `tail` events at or before
        /// `before` instead of the full forward walk from `since`.
        /// Maps to `ChannelPort::peek_tail`. When absent the legacy
        /// forward `since` semantics apply.
        #[serde(default)]
        tail: Option<usize>,
        /// Line-number cursor bounding the tail read from above
        /// (events strictly older than this line). Ignored unless
        /// `tail` is set.
        #[serde(default)]
        before: Option<String>,
        /// Search mode: case-insensitive substring match on `Posted`
        /// text. When `query` or `author` is set, the daemon runs
        /// `ChannelPort::search` (backward filtered scan; `tail` acts
        /// as the match cap, `before` as the scan anchor) instead of
        /// peeking.
        #[serde(default)]
        query: Option<String>,
        /// Search mode: exact `Posted` author match (wire form, e.g.
        /// `user:alice`).
        #[serde(default)]
        author: Option<String>,
    },

    /// PR-2b: subscribe to live events for `channel`. The daemon
    /// replays events from `since` (None = from start) as a series of
    /// `ChannelEventReceived` packets, then holds the connection open
    /// and forwards new events as they arrive (signalled by the
    /// dispatcher after `append_remote_event` succeeds). The stream
    /// closes when the client disconnects or the daemon shuts down.
    ///
    /// Wire-compatible with the chat's `PrincipalSendStream` shape
    /// (request → stream of packets → `Done` on close) so the
    /// desktop Tauri backend can reuse the existing stream-forwarding
    /// path that already emits `peko-stream` events for the chat.
    ///
    /// ADR-057: the reader's identity is derived server-side from the
    /// connection — same caller-derived membership gate as
    /// `ChannelPeek`.
    #[serde(rename = "channel_events_watch")]
    ChannelEventsWatch {
        request_id: u64,
        channel: String,
        since: Option<String>,
    },

    /// List members of `channel`.
    #[serde(rename = "channel_members")]
    ChannelMembers { request_id: u64, channel: String },

    /// List channels where `principal_name` is a member.
    #[serde(rename = "channel_list")]
    ChannelList {
        request_id: u64,
        principal_name: String,
    },

    /// Remove `principal_name` from `channel` (operator callers;
    /// answers `channel_left`), or, with no `principal_name`, the
    /// caller themself — a person leaving a group (answers
    /// `channel_member_left`).
    #[serde(rename = "channel_leave")]
    ChannelLeave {
        request_id: u64,
        channel: String,
        #[serde(default)]
        principal_name: Option<String>,
    },

    /// Copy a Runtime-tier channel into the Shared tier (PR-3d).
    /// Authority gate (`channel:write_shared`) is enforced by the
    /// daemon handler; the in-process CLI fallback path performs
    /// the same check via `RuntimeAuthority`.
    #[serde(rename = "channel_pin_to_shared")]
    ChannelPinToShared { request_id: u64, channel: String },

    /// A channel's kind, name, members, and how each peko hosted here
    /// wakes in it (ADR-082). Members only, like `ChannelPeek`.
    #[serde(rename = "channel_info")]
    ChannelInfo { request_id: u64, channel: String },

    /// Open, or find, the local user's DM with the peko named by `hub_id`,
    /// hosted on another runtime (ADR-090 D2). `hub_id` is its PekoHub ID
    /// or `@owner/name`; the answer's `hub_id` is always the ID. The
    /// runtime resolves it through PekoHub — with `token`, the caller's
    /// PekoHub access token, when given (used for that one request and
    /// never stored), else with the runtime's own proof, which PekoHub
    /// answers as the runtime's person — and invites it over the tunnel.
    /// Then post and read with `channel_post` / `channel_peek` /
    /// `channel_events_watch`. Local callers only. Answered with
    /// `channel_remote_dm_opened`.
    #[serde(rename = "channel_open_remote_dm")]
    ChannelOpenRemoteDm {
        request_id: u64,
        hub_id: String,
        #[serde(default)]
        token: Option<String>,
    },

    /// Open, or find, a DM with another person, whose PekoHub account is
    /// `account` (ADR-095 D6). The first time, the person gets a message
    /// request; posts wait in this copy until they accept. Local callers
    /// only; answered with `channel_person_dm_opened`.
    #[serde(rename = "channel_open_person_dm")]
    ChannelOpenPersonDm {
        request_id: u64,
        account: String,
        /// What to call them here until their runtime says.
        #[serde(default)]
        name: Option<String>,
    },

    /// This runtime's person's DMs with other people (ADR-095 D6). Local
    /// callers only; answered with `channel_person_dms_result`.
    #[serde(rename = "channel_person_dms")]
    ChannelPersonDms { request_id: u64 },

    /// This runtime's person's DMs with pekos on other runtimes, the ones
    /// opened here and the ones that followed them from their other
    /// computers (ADR-090, ADR-095 D5). Local callers only; answered with
    /// `channel_peko_dms_result`.
    #[serde(rename = "channel_peko_dms")]
    ChannelPekoDms { request_id: u64 },

    /// The people asking this runtime's person to DM (ADR-095 D6), newest
    /// first. Local callers only; answered with `channel_dm_requests_result`.
    #[serde(rename = "channel_dm_requests")]
    ChannelDmRequests { request_id: u64 },

    /// Answer a DM request (ADR-095 D6): `accept`, `decline`, or `block`.
    /// Accepting opens the DM and tells the asker's runtime; declining and
    /// blocking tell nobody. Local callers only; answered with
    /// `channel_person_dm_opened` on accept, else `Done`.
    #[serde(rename = "channel_dm_request_answer")]
    ChannelDmRequestAnswer {
        request_id: u64,
        channel: String,
        answer: String,
    },

    /// Block (`blocked: true`) or unblock a person by PekoHub account
    /// (ADR-095 D6). Local callers only; answered with
    /// `channel_blocked_people`.
    #[serde(rename = "channel_block_person")]
    ChannelBlockPerson {
        request_id: u64,
        account: String,
        blocked: bool,
    },

    /// The people this runtime's person blocked. Local callers only;
    /// answered with `channel_blocked_people`.
    #[serde(rename = "channel_blocked")]
    ChannelBlocked { request_id: u64 },

    /// Scroll-back in a DM with a remote peko (ADR-091 D4): the page of
    /// posts before `before` (a `msg_id`), from the peko's host. Not
    /// stored on this runtime. Local callers only; answered with
    /// `ChannelHistoryPage`.
    #[serde(rename = "channel_history_older")]
    ChannelHistoryOlder {
        request_id: u64,
        channel: String,
        before: String,
    },

    /// The models the peko in `channel` — this account's DM with one of
    /// its pekos on another runtime — can answer its owner with, from the
    /// peko's host (ADR-097 D1). Local callers only; answered with
    /// `ChannelPekoModelsResult`.
    #[serde(rename = "channel_peko_models")]
    ChannelPekoModels { request_id: u64, channel: String },

    /// What the peko in `channel` — this account's DM with one of its
    /// pekos on another runtime — has used this cycle, with its limits,
    /// from the peko's host (ADR-154 D1). Local callers only; answered
    /// with `QuotaStatus`, as `QuotaGet` is for a peko hosted here.
    #[serde(rename = "channel_peko_usage")]
    ChannelPekoUsage { request_id: u64, channel: String },

    /// The approval requests waiting for you, the owner of the peko in
    /// `channel` — this account's DM with one of its pekos on another
    /// runtime — from the peko's host (ADR-099 D1). Local callers only;
    /// answered with `ChannelPekoApprovalsResult`.
    #[serde(rename = "channel_peko_approvals")]
    ChannelPekoApprovals { request_id: u64, channel: String },

    /// Your decision on approval request `id` of the peko in `channel`,
    /// applied by its host as `approval_decide` (ADR-099 D2). The owner's
    /// own action — the desktop's buttons — never a message. Local
    /// callers only; answered with `ApprovalDecided`.
    #[serde(rename = "channel_peko_approval_decide")]
    ChannelPekoApprovalDecide {
        request_id: u64,
        channel: String,
        id: String,
        approve: bool,
        #[serde(default)]
        always: bool,
    },

    /// One thing you ask of the browser of the peko in `channel`, your
    /// DM with a peko on another of your computers (ADR-119 D6): `verb`
    /// is `state`, `frame`, `control`, `input` or `open`, carried out by
    /// its host. Local callers only; answered with `BrowserResult`.
    #[serde(rename = "channel_peko_browser")]
    ChannelPekoBrowser {
        request_id: u64,
        channel: String,
        verb: String,
        #[serde(default)]
        args: serde_json::Value,
    },

    /// The groups inviting this runtime's person (ADR-092 D2), newest
    /// first. Local callers only; answered with `ChannelInvitationsResult`.
    #[serde(rename = "channel_invitations")]
    ChannelInvitations { request_id: u64 },

    /// The groups this runtime's person joined from other runtimes
    /// (ADR-092 D2). Local callers only; answered with
    /// `ChannelPersonGroupsResult`.
    #[serde(rename = "channel_person_groups")]
    ChannelPersonGroups { request_id: u64 },

    /// Accept or decline a group's invitation (ADR-092 D2): accepting
    /// joins the group here and tells its home. Local callers only;
    /// answered with `Done`.
    #[serde(rename = "channel_invitation_answer")]
    ChannelInvitationAnswer {
        request_id: u64,
        channel: String,
        accept: bool,
    },

    /// Join a group by its invite link
    /// (ADR-092 D5, ADR-150 D6): PekoHub hands the request to a computer
    /// of the group's owner, which decides by the group's
    /// roster chain. Local callers only; answered with `ChannelGroupJoined`
    /// once the request is on its way (the group arrives with that
    /// computer's invitation).
    /// With `peko` (a name or local id of a peko the caller owns), that
    /// peko joins, for itself (ADR-098 D2); without, the person does.
    #[serde(rename = "channel_group_join")]
    ChannelGroupJoin {
        request_id: u64,
        link: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peko: Option<String>,
    },

    /// Register an invite-only group. Only the owner may register it.
    #[serde(rename = "channel_group_register")]
    ChannelGroupRegister {
        request_id: u64,
        channel: String,
        /// `invite_only`.
        visibility: String,
    },

    /// Make an invite link to a registered group good for `days` (default
    /// 7, at most 30), or with `revoke` stop every link (ADR-092 D5). As
    /// for `ChannelGroupRegister`; answered with `ChannelGroupLinkResult`.
    #[serde(rename = "channel_group_link")]
    ChannelGroupLink {
        request_id: u64,
        channel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
        #[serde(default)]
        revoke: bool,
    },

    /// The peko's access matrix (ADR-134 D15): with `actor`, that actor's
    /// resolved column; without, the whole matrix with stops, cards
    /// waiting and recent changes. The peko's owner only; answered with
    /// `access_shown`.
    #[serde(rename = "access_show")]
    AccessShow {
        request_id: u64,
        principal_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
    },

    /// Change the peko's access matrix (ADR-134 D10/D11): `changes` as the
    /// `Access` tool's `set` takes them. A change with a risk line needs
    /// `confirm`; without it nothing is applied and the answer says why.
    /// The peko's owner, on this computer; answered with `access_set_result`.
    #[serde(rename = "access_set")]
    AccessSet {
        request_id: u64,
        principal_name: String,
        changes: serde_json::Value,
        #[serde(default)]
        confirm: bool,
    },

    /// Take back an applied change (newest when `id` is omitted). The
    /// peko's owner, on this computer; answered with `access_set_result`.
    #[serde(rename = "access_undo")]
    AccessUndo {
        request_id: u64,
        principal_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },

    /// The group owner removes a member by signing a roster change.
    /// The group's owner is never removed. Answered with
    /// `ChannelMemberLeft`.
    #[serde(rename = "channel_remove")]
    ChannelRemove {
        request_id: u64,
        channel: String,
        /// The member's address (`user:hub:<id>`, `principal:hub:<id>`, …).
        member: String,
    },

    /// Hand a group to another of its members (ADR-150 D10): `to`
    /// becomes its owner, the caller stays a member. Only the owner, and
    /// only a group with a signed roster. Answered with `Done`.
    #[serde(rename = "channel_transfer")]
    ChannelTransfer {
        request_id: u64,
        channel: String,
        /// The new owner's address.
        to: String,
    },

    /// Rename a group (ADR-150 D2): its owner, on any of
    /// their computers. Only a group with a signed roster: the new name
    /// is a link on it, which every member's computer follows. Answered
    /// with `Done`.
    #[serde(rename = "channel_rename")]
    ChannelRename {
        request_id: u64,
        channel: String,
        /// The new name: 1 to 128 characters.
        name: String,
    },

    /// Set what starts a turn for `principal_name` in a group
    /// (`human` / `mention` / `off`, ADR-082 D3). Groups only — a DM
    /// always wakes on human posts — and only the peko's owner.
    #[serde(rename = "channel_set_wake")]
    ChannelSetWake {
        request_id: u64,
        channel: String,
        principal_name: String,
        wake: String,
    },

    /// ADR-101: read a group's board, or change it with `op` first. The
    /// change is posted as `sender_name` (a peko the caller operates) or,
    /// when absent, as the caller. Groups only. Answered with
    /// `ChannelBoardResult`.
    /// The posts in `channel` not yet delivered to a member on another
    /// runtime (that runtime has been away since, e.g. asleep), by
    /// `msg_id`. Members only. Answered with `ChannelUndeliveredResult`.
    #[serde(rename = "channel_undelivered")]
    ChannelUndelivered { request_id: u64, channel: String },

    /// ADR-128 D6: how often other pekos may wake `principal_name` in a
    /// group, and what waits past that. With `per_hour` / `per_day` (a
    /// number, or `none`) it sets the limits first; with `reset` it lets
    /// the peko continue (what was spent is forgotten, so held posts
    /// reach it at once). Groups only, and only the peko's owner.
    /// Answered with `ChannelWakesResult`.
    #[serde(rename = "channel_wakes")]
    ChannelWakes {
        request_id: u64,
        channel: String,
        principal_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        per_hour: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        per_day: Option<String>,
        #[serde(default)]
        reset: bool,
    },

    /// ADR-133 D5: stop `actor` from reaching `principal_name` — for a
    /// while (`for_`, `"30m"`, `"6h"`, `"2d"`, at most 7 days) or, without
    /// it, until lifted — or with `lift` let them reach it again. The
    /// peko's owner only, and never on themself. Answered with
    /// `VisitorBlocksResult`.
    #[serde(rename = "visitor_block_set")]
    VisitorBlockSet {
        request_id: u64,
        principal_name: String,
        actor: String,
        #[serde(default, rename = "for", skip_serializing_if = "Option::is_none")]
        for_: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default)]
        lift: bool,
    },

    /// ADR-133 D5: whom `principal_name` stopped (with `all`, ended stops
    /// too). The peko's owner only. Answered with `VisitorBlocksResult`.
    #[serde(rename = "visitor_block_list")]
    VisitorBlockList {
        request_id: u64,
        principal_name: String,
        #[serde(default)]
        all: bool,
    },

    #[serde(rename = "channel_board")]
    ChannelBoard {
        request_id: u64,
        channel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op: Option<peko_protocol::channel::BoardOp>,
    },

    /// ADR-111 D3: show a code that adds a device to this account (a
    /// phone scans it, another computer types it): single use, ten
    /// minutes. Local callers only; this computer must be on its account's
    /// list. Answered with `DeviceCodeShown`.
    #[serde(rename = "device_add")]
    DeviceAdd { request_id: u64 },

    /// ADR-111 D3: join this computer to its account's devices with a code
    /// shown on a device already on them. Answers `done` once the device
    /// list has this computer on it (up to two minutes). Local callers only.
    #[serde(rename = "device_join")]
    DeviceJoin { request_id: u64, code: String },

    /// ADR-153 D3: new devices asking to join this account, shown on this
    /// one. Answered with `DeviceJoinRequestsResult`. Local callers only.
    #[serde(rename = "device_join_requests")]
    DeviceJoinRequests { request_id: u64 },

    /// ADR-151 §8 R2: stop the account's reset (`DevicesView.reset`). On
    /// the computer that asked for it, its sign-in is undone too. Answered
    /// with `Done`. Local callers only.
    #[serde(rename = "device_reset_stop")]
    DeviceResetStop { request_id: u64 },

    /// ADR-153 D2: the person's answer to a device asking to join: the
    /// number it shows, or none for *Not me*. Answered with
    /// `DeviceJoinAnswered` once the device is on the list; a number that
    /// does not match is an `Error` starting `[mismatch]`, and the ask is
    /// over. Local callers only.
    #[serde(rename = "device_join_answer")]
    DeviceJoinAnswer {
        request_id: u64,
        request: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<String>,
    },

    /// ADR-151 D3: make this account's recovery key, replacing the one on
    /// its list. Answered with `RecoveryKeyMade`: the key, shown once and
    /// kept nowhere. Local callers only; this computer must be on the list.
    #[serde(rename = "recovery_key_make")]
    RecoveryKeyMake { request_id: u64 },

    /// ADR-111: this account's devices, whether this computer is on them,
    /// and what waits for the owner about the account (owner changes,
    /// pekos' new identities, contacts' devices that start over). Local
    /// callers only. Answered with `DeviceListResult`.
    #[serde(rename = "device_list")]
    DeviceList { request_id: u64 },

    /// ADR-145 D11: what this computer lends to the owner's pekos, calls
    /// waiting for the person here, recent lent calls, what other
    /// computers lend the pekos here, and the account's pekos this one
    /// may lend to. With `log`, that many lines of the record of lent
    /// calls. Local callers only. Answered with `LendingResult`.
    #[serde(rename = "lending_list")]
    LendingList {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log: Option<u32>,
    },

    /// ADR-145 D3: lend tools on this computer to one of the owner's
    /// pekos on another computer (`peko`: its name or key; `on`: that
    /// computer, when the name is not enough), replacing what it was lent.
    /// No `tools` takes everything back. The person at this computer
    /// only: refused to an HTTP key, a phone and another computer.
    /// Answered with `LendingResult`.
    #[serde(rename = "lending_set")]
    LendingSet {
        request_id: u64,
        peko: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
        #[serde(default)]
        tools: Vec<String>,
        #[serde(default)]
        roots: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ask: Vec<String>,
    },

    /// ADR-145 D3: take lending back. On this computer, or with
    /// `computer`, on another of the owner's computers (sent there). No
    /// `peko`: every peko; no `tools` and no `roots`: everything. Never
    /// widens. Local callers only. Answered with `LendingResult`.
    #[serde(rename = "lending_withdraw")]
    LendingWithdraw {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computer: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peko: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roots: Option<Vec<String>>,
    },

    /// ADR-145 D3: the person here allows or refuses a lent call waiting
    /// for them (`ask`). The person at this computer only. Answered with
    /// `LendingResult`.
    #[serde(rename = "lending_decide")]
    LendingDecide {
        request_id: u64,
        call_id: String,
        allow: bool,
    },

    /// Read which of this computer's pekos are in a community, or bring one
    /// in or take one out (ADR-159 D2a).
    #[serde(rename = "community_hosting")]
    CommunityHosting {
        request_id: u64,
        hub: String,
        community_id: uuid::Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change: Option<HostingChange>,
    },

    /// ADR-125 D9: how this computer connects to its other computers and
    /// people's, and the path to each (`direct`, `relay`, `waiting`,
    /// `offline`). Local callers only. Answered with `NetworkStatusResult`.
    #[serde(rename = "network_status")]
    NetworkStatus { request_id: u64 },

    /// ADR-125 D9: set any of the `[network]` link settings; writes
    /// `runtime.toml` and applies them at once (starts or stops the
    /// listener, closes links no longer admitted, tells peers whether
    /// this computer takes relayed frames). An absent field is left as it
    /// is; an empty `direct_listen` goes back to the default. Local
    /// callers only. Answered with `NetworkStatusResult`.
    #[serde(rename = "network_settings_set")]
    NetworkSettingsSet {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<crate::common::types::config::Connection>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direct_with: Option<crate::common::types::config::DirectWith>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direct_listen: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direct_addresses: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direct_peers: Option<Vec<String>>,
    },

    /// ADR-125 D9: dial a computer's known addresses now (every one's,
    /// without `runtime_id`), without waiting for the backoff. Local
    /// callers only. Answered with `Done`.
    #[serde(rename = "network_link_retry")]
    NetworkLinkRetry {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_id: Option<String>,
    },

    /// ADR-112: the code of an identity as this computer holds it, to
    /// compare with its owner's: `account`, `user:hub:<id>`,
    /// `peko:hub:<id>`, or one of your pekos by name or id. Local callers
    /// only. Answered with `IdentityCodeResult` (`code` absent when this
    /// computer holds no identity for it yet).
    #[serde(rename = "identity_code")]
    IdentityCode { request_id: u64, of: String },

    /// ADR-111 D4: remove a device from the account (by its id, or a
    /// phone's Hub id); every computer stops acting on it. Local callers
    /// only. Answers `done`.
    #[serde(rename = "device_remove")]
    DeviceRemove { request_id: u64, device_id: String },

    /// ADR-111 D6: decide one of `device_list`'s `security` requests.
    /// Local callers only. Answered with `ApprovalDecided`.
    #[serde(rename = "security_decide")]
    SecurityDecide {
        request_id: u64,
        id: String,
        approve: bool,
    },

    /// ADR-108 D5: the person has seen `channel` up to a post. Name it by
    /// `msg_id`, or give `at` (RFC 3339) for the newest post at or before
    /// that time, which is what a client that shows a thread by time
    /// knows. Exactly one of the two. Moves their read mark forward (never
    /// back) and tells their other computers. Local callers only. Answered
    /// with `ChannelReadMarked`.
    #[serde(rename = "channel_mark_read")]
    ChannelMarkRead {
        request_id: u64,
        channel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        msg_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
    },

    /// ADR-108 D5: the person's read mark and unread count in each of
    /// their conversations. Local callers only. Answered with
    /// `ChannelReadStateResult`.
    #[serde(rename = "channel_read_state")]
    ChannelReadState { request_id: u64 },

    /// ADR-140 D4: who is answering in the person's conversations, on
    /// this computer or heard from another. Answered from memory; a
    /// client that shows it asks about once a second. With
    /// `include_typing` (ADR-161 D3) the answer also says who is typing.
    #[serde(rename = "channel_activity")]
    ChannelActivity {
        request_id: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_typing: bool,
    },

    /// ADR-161 D3: one window of Peko Chat says its person is typing in
    /// `channel` (`typing`) or stopped. `source` is the window's own id for
    /// its lifetime and `seq` orders its words. Answered with
    /// `ChannelTypingResult`; `accepted` is false while the person's
    /// *Show when I'm typing* is off (a start is dropped; a stop counts).
    #[serde(rename = "channel_typing")]
    ChannelTyping {
        request_id: u64,
        channel: String,
        source: String,
        seq: u64,
        typing: bool,
    },

    /// ADR-161 D3: whether this computer tells others its person is
    /// typing. Answered with `TypingSettingsResult`.
    #[serde(rename = "typing_settings")]
    TypingSettings { request_id: u64 },

    /// ADR-161 D3: turn *Show when I'm typing* on or off for this
    /// computer's person (terminal callers only). Answered with
    /// `TypingSettingsResult`.
    #[serde(rename = "typing_settings_set")]
    TypingSettingsSet { request_id: u64, enabled: bool },

    /// ADR-155 D1: the annotations kept on `channel_id`'s messages for
    /// the owner: notes written by the owner's pekos or by the owner,
    /// kept on this computer and sent to no one. The person must be a
    /// member of the conversation. Local callers only. Answered with
    /// `ChannelAnnotationsResult`. A client learns that they changed
    /// from `annotations_rev` in `channel_read_state`.
    #[serde(rename = "channel_annotations")]
    ChannelAnnotations { request_id: u64, channel_id: String },

    /// ADR-155 D4: which peko sits in on `channel_id`, a conversation
    /// the person is a member of: whose messages start its turns, and the
    /// owner's words for it. Local callers only. Answered with
    /// `ChannelSitInResult`.
    #[serde(rename = "channel_sit_in")]
    ChannelSitIn { request_id: u64, channel_id: String },

    /// ADR-155 D4: the owner has one of their pekos sit in on
    /// `channel_id`, changes it, or ends it. `principal` is the peko's
    /// local id or name (left out: the one already sitting in). `on` is
    /// `others` (each message someone other than the owner writes starts
    /// a turn), `all` (the owner's too) or `off` (it ends). `brief` is
    /// the owner's words for those turns (left out: what was kept stays).
    /// One peko sits in on a conversation: another replaces it. The peko
    /// is not a member, posts nothing there, and the conversation's other
    /// computers are told nothing. Local callers only. Answered with
    /// `ChannelSitInResult`.
    #[serde(rename = "channel_sit_in_set")]
    ChannelSitInSet {
        request_id: u64,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        principal: Option<String>,
        on: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        brief: Option<String>,
    },

    /// ADR-155 D1: the owner writes or removes an annotation themself.
    /// To write: `on` (a message's `msg_id`) and `text`, with an optional
    /// `label`; the owner has one annotation per label on a message, and
    /// writing it again replaces it. To remove: `remove: true` with `id`
    /// (any author's annotation) or with `on` and `label` (the owner's
    /// own). Local callers only. Answered with `ChannelAnnotated`.
    #[serde(rename = "channel_annotate")]
    ChannelAnnotate {
        request_id: u64,
        channel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remove: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },

    /// Keep a message and send it at `deliver_at`, the way
    /// `principal_send_stream` (a peko) or `channel_post` (a channel)
    /// would send it then. Only the engine's own computer may schedule.
    /// The engine copies the attached files when it takes the request,
    /// so they may change or go afterwards. A message whose time passed
    /// while the engine was off is sent when it starts. Answered with
    /// `ScheduledSaved`.
    #[serde(rename = "scheduled_add")]
    ScheduledAdd {
        request_id: u64,
        target: ScheduledTarget,
        text: String,
        deliver_at: chrono::DateTime<chrono::Utc>,
        /// Absolute paths of files to send with the message.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
    },

    /// The messages waiting to be sent, soonest first. Answered with
    /// `ScheduledListResult`.
    #[serde(rename = "scheduled_list")]
    ScheduledList { request_id: u64 },

    /// Drop a waiting message. Answered with `Done`.
    #[serde(rename = "scheduled_cancel")]
    ScheduledCancel { request_id: u64, id: String },

    /// Send a waiting message now, whether its time has come or it
    /// could not be sent before. Answered with `Done` once it is due:
    /// the send itself follows.
    #[serde(rename = "scheduled_send_now")]
    ScheduledSendNow { request_id: u64, id: String },

    /// Change a waiting message: what it says, when it is sent, or both.
    /// What is left out stays. A new time must be in the future, and
    /// clears the reason of a message that could not be sent before.
    /// Answered with `ScheduledSaved`.
    #[serde(rename = "scheduled_update")]
    ScheduledUpdate {
        request_id: u64,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deliver_at: Option<chrono::DateTime<chrono::Utc>>,
    },
}

impl RequestPacket {
    /// Get the request ID from any variant
    #[must_use]
    pub fn request_id(&self) -> u64 {
        match self {
            Self::ExecuteTool { request_id, .. }
            | Self::Ping { request_id }
            | Self::Shutdown { request_id, .. }
            | Self::PrincipalList { request_id }
            | Self::PrincipalGet { request_id, .. }
            | Self::PrincipalCreate { request_id, .. }
            | Self::PrincipalReload { request_id, .. }
            | Self::PrincipalUpdate { request_id, .. }
            | Self::PrincipalRemove { request_id, .. }
            | Self::PrincipalRename { request_id, .. }
            | Self::PrincipalAvatarSet { request_id, .. }
            | Self::AvatarPrepare { request_id, .. }
            | Self::AvatarGet { request_id, .. }
            | Self::ModelList { request_id }
            | Self::ModelReload { request_id }
            | Self::ModelTemplates { request_id }
            | Self::ModelDiscover { request_id, .. }
            | Self::ProviderList { request_id, .. }
            | Self::ModelBalance { request_id, .. }
            | Self::ModelAdd { request_id, .. }
            | Self::ModelUpdate { request_id, .. }
            | Self::ModelRemove { request_id, .. }
            | Self::ModelTest { request_id, .. }
            | Self::CredentialList { request_id, .. }
            | Self::CredentialGet { request_id, .. }
            | Self::CredentialGetMaterial { request_id, .. }
            | Self::CredentialSet { request_id, .. }
            | Self::CredentialDelete { request_id, .. }
            | Self::ChatgptSignInStart { request_id, .. }
            | Self::ChatgptSignInStatus { request_id, .. }
            | Self::ChatgptSignInCancel { request_id, .. }
            | Self::BindingList { request_id }
            | Self::BindingGet { request_id, .. }
            | Self::BindingSet { request_id, .. }
            | Self::BindingDelete { request_id, .. }
            | Self::SystemStatus { request_id }
            | Self::SystemDoctor { request_id }
            | Self::AuditQuery { request_id, .. }
            | Self::ScheduledAdd { request_id, .. }
            | Self::ScheduledList { request_id }
            | Self::ScheduledCancel { request_id, .. }
            | Self::ScheduledSendNow { request_id, .. }
            | Self::ScheduledUpdate { request_id, .. }
            | Self::SystemClean { request_id, .. }
            | Self::RuntimeId { request_id }
            | Self::RuntimeInfo { request_id }
            | Self::AuthApiKeyCreate { request_id, .. }
            | Self::AuthApiKeyList { request_id }
            | Self::AuthApiKeyRevoke { request_id, .. }
            | Self::AuthStatus { request_id }
            | Self::TunnelStop { request_id }
            | Self::TunnelStatus { request_id }
            | Self::RuntimeRegister { request_id, .. }
            | Self::RuntimeUnregister { request_id, .. }
            | Self::ComputerRemove { request_id, .. }
            | Self::AccountSignIn { request_id, .. }
            | Self::AccountSignInCode { request_id, .. }
            | Self::AccountSignInRecovery { request_id, .. }
            | Self::AccountSignInCancel { request_id }
            | Self::AccountSignInWait { request_id, .. }
            | Self::AccountSignInStartOver { request_id }
            | Self::AccountSignOut { request_id }
            | Self::PersonNameSet { request_id, .. }
            | Self::PersonProfileSet { request_id, .. }
            | Self::PersonAvatarSet { request_id, .. }
            | Self::PagePreview { request_id, .. }
            | Self::PageHistory { request_id, .. }
            | Self::PageRestore { request_id, .. }
            | Self::PagePublish { request_id, .. }
            | Self::PageList { request_id }
            | Self::PageRemove { request_id, .. }
            | Self::SeedPublish { request_id, .. }
            | Self::Status { request_id }
            | Self::InstanceSetStatus { request_id, .. }
            | Self::InstanceSetExposure { request_id, .. }
            | Self::PrincipalSend { request_id, .. }
            | Self::PrincipalSendStream { request_id, .. }
            | Self::PrincipalLog { request_id, .. }
            | Self::PrincipalLogWatch { request_id, .. }
            | Self::PrincipalAccessGet { request_id, .. }
            | Self::PrincipalAccessSet { request_id, .. }
            | Self::PrincipalSentWatch { request_id, .. }
            | Self::PrincipalExport { request_id, .. }
            | Self::PrincipalImport { request_id, .. }
            | Self::PrincipalImportPreview { request_id, .. }
            | Self::PrincipalGrantPermission { request_id, .. }
            | Self::PrincipalRevokePermission { request_id, .. }
            | Self::PrincipalTransfer { request_id, .. }
            | Self::PrincipalSetStatus { request_id, .. }
            | Self::PrincipalRegister { request_id, .. }
            | Self::PrincipalPermissions { request_id, .. }
            | Self::PrincipalMintInvite { request_id, .. }
            | Self::PrincipalRevokeInvite { request_id, .. }
            | Self::PrincipalStop { request_id, .. }
            | Self::ApprovalList { request_id, .. }
            | Self::PrincipalSetupStatus { request_id, .. }
            | Self::PrincipalSetupRun { request_id, .. }
            | Self::ApprovalDecide { request_id, .. }
            | Self::SecretList { request_id, .. }
            | Self::SecretProvide { request_id, .. }
            | Self::SecretDecline { request_id, .. }
            | Self::SecretDelete { request_id, .. }
            | Self::Browser { request_id, .. }
            | Self::ComputerState { request_id }
            | Self::ComputerResume { request_id }
            | Self::ComputerStop { request_id }
            | Self::ComputerSetup { request_id }
            | Self::TurnChanges { request_id, .. }
            | Self::TurnUndo { request_id, .. }
            | Self::QuotaGet { request_id, .. }
            | Self::QuotaSet { request_id, .. }
            | Self::QuotaReset { request_id, .. }
            | Self::UsageReport { request_id, .. }
            | Self::ChannelCreate { request_id, .. }
            | Self::ChannelInvite { request_id, .. }
            | Self::ChannelRemove { request_id, .. }
            | Self::ChannelTransfer { request_id, .. }
            | Self::ChannelRename { request_id, .. }
            | Self::AccessShow { request_id, .. }
            | Self::AccessSet { request_id, .. }
            | Self::AccessUndo { request_id, .. }
            | Self::ChannelPost { request_id, .. }
            | Self::ChannelPeek { request_id, .. }
            | Self::ChannelEventsWatch { request_id, .. }
            | Self::ChannelMembers { request_id, .. }
            | Self::ChannelList { request_id, .. }
            | Self::ChannelLeave { request_id, .. }
            | Self::ChannelPinToShared { request_id, .. }
            | Self::ChannelInfo { request_id, .. }
            | Self::ChannelOpenRemoteDm { request_id, .. }
            | Self::ChannelOpenPersonDm { request_id, .. }
            | Self::ChannelDmRequests { request_id }
            | Self::ChannelPersonDms { request_id }
            | Self::ChannelPekoDms { request_id }
            | Self::ChannelDmRequestAnswer { request_id, .. }
            | Self::ChannelBlockPerson { request_id, .. }
            | Self::ChannelBlocked { request_id }
            | Self::ChannelHistoryOlder { request_id, .. }
            | Self::ChannelPekoModels { request_id, .. }
            | Self::ChannelPekoUsage { request_id, .. }
            | Self::ChannelPekoApprovals { request_id, .. }
            | Self::ChannelPekoApprovalDecide { request_id, .. }
            | Self::ChannelPekoBrowser { request_id, .. }
            | Self::ChannelInvitations { request_id }
            | Self::ChannelPersonGroups { request_id }
            | Self::ChannelInvitationAnswer { request_id, .. }
            | Self::ChannelGroupJoin { request_id, .. }
            | Self::ChannelGroupRegister { request_id, .. }
            | Self::ChannelGroupLink { request_id, .. }
            | Self::ChannelSetWake { request_id, .. }
            | Self::ChannelWakes { request_id, .. }
            | Self::VisitorBlockSet { request_id, .. }
            | Self::VisitorBlockList { request_id, .. }
            | Self::ChannelBoard { request_id, .. }
            | Self::ChannelUndelivered { request_id, .. }
            | Self::DeviceAdd { request_id }
            | Self::DeviceJoinRequests { request_id }
            | Self::DeviceResetStop { request_id }
            | Self::DeviceJoinAnswer { request_id, .. }
            | Self::RecoveryKeyMake { request_id }
            | Self::DeviceJoin { request_id, .. }
            | Self::DeviceList { request_id }
            | Self::CommunityHosting { request_id, .. }
            | Self::NetworkStatus { request_id }
            | Self::LendingList { request_id, .. }
            | Self::LendingSet { request_id, .. }
            | Self::LendingWithdraw { request_id, .. }
            | Self::LendingDecide { request_id, .. }
            | Self::NetworkSettingsSet { request_id, .. }
            | Self::NetworkLinkRetry { request_id, .. }
            | Self::IdentityCode { request_id, .. }
            | Self::DeviceRemove { request_id, .. }
            | Self::SecurityDecide { request_id, .. }
            | Self::ChannelMarkRead { request_id, .. }
            | Self::ChannelReadState { request_id }
            | Self::ChannelActivity { request_id, .. }
            | Self::ChannelTyping { request_id, .. }
            | Self::TypingSettings { request_id }
            | Self::TypingSettingsSet { request_id, .. }
            | Self::ChannelAnnotations { request_id, .. }
            | Self::ChannelAnnotate { request_id, .. }
            | Self::ChannelSitIn { request_id, .. }
            | Self::ChannelSitInSet { request_id, .. } => *request_id,
        }
    }

    /// Resolve the canonical `ActorRef` subject for a grant/revoke
    /// packet. The legacy ADR-033 wire shape was removed in issue #30;
    /// every grant/revoke packet now carries the subject inline.
    ///
    /// Only the four grant/revoke variants carry a subject. For any
    /// other variant this method returns `Ok(ActorRef::User(""))` so
    /// callers can use the same match arm — but in practice the server
    /// only calls this inside the grant/revoke arms.
    #[must_use]
    pub fn resolved_subject(&self) -> peko_auth::ActorRef {
        use peko_auth::ActorRef;

        match self {
            Self::PrincipalGrantPermission { subject, .. }
            | Self::PrincipalRevokePermission { subject, .. } => subject.clone(),
            // Non-grant/revoke packets have no subject. Return the
            // default sentinel so the caller doesn't have to special-case.
            _ => ActorRef::User("".into()),
        }
    }

    /// Serialize to JSON bytes
    ///
    /// # Errors
    /// Returns error if serialization fails
    pub fn to_bytes(&self) -> anyhow::Result<Vec<u8>> {
        let json = serde_json::to_vec(self)?;
        if json.len() > MAX_PACKET_SIZE {
            anyhow::bail!(
                "Packet size {} exceeds maximum {}",
                json.len(),
                MAX_PACKET_SIZE
            );
        }
        Ok(json)
    }

    /// Deserialize from JSON bytes
    ///
    /// # Errors
    /// Returns error if deserialization fails
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }

    /// Extract the auth credential from this request.
    ///
    /// For v0.1.0, this always returns `AuthCredential::None` because
    /// `RequestPacket` variants do not carry auth directly. Use
    /// `AuthenticatedRequest::from_bytes` to parse requests that include auth.
    #[must_use]
    pub fn auth(&self) -> AuthCredential {
        AuthCredential::None
    }
}

/// Cumulative token usage for a completed run, surfaced on the
/// `ResponsePacket::RunSummary` packet. Mirrors the `AgenticEvent::Usage`
/// shape (`peko-rs/events/src/lib.rs:239-251`) — three `u32` fields,
/// no cache/reasoning tokens (those live upstream in
/// `peko_message::TokenUsage` and are intentionally lossy at the
/// `AgenticEvent` boundary; widening that is a separate concern).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RunUsageSummary {
    /// Prompt tokens consumed across the run.
    #[serde(default)]
    pub prompt_tokens: u32,
    /// Completion tokens generated across the run.
    #[serde(default)]
    pub completion_tokens: u32,
    /// Total tokens consumed across the run.
    #[serde(default)]
    pub total_tokens: u32,
}

/// One tool-call error observed during a run, surfaced on
/// `ResponsePacket::RunSummary`. `tool_name` is the name as it
/// appeared on the most recent `ToolStart` event for the same
/// `tool_id`; missing when no `ToolStart` was seen before the
/// failure (the runtime still records the error so users can see
/// `success: false` regardless). `error_message` is the
/// short-truncated error text the tool returned in `result`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ToolErrorEntry {
    #[serde(default)]
    pub tool_id: String,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub error_message: String,
}

/// Schema version carried on every `PrincipalLogMessage` row.
pub const PRINCIPAL_LOG_SCHEMA_VERSION: u8 = 1;

/// One bootstrap command of a peko's seed and how it stands (issue
/// #818): the shell commands that run before its first turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BootstrapStepInfo {
    pub name: String,
    /// `ok` | `skipped` (no command for this computer) | `failed` |
    /// `pending`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Why it failed, in a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The end of what its command printed, with secret values taken
    /// out; at most 2000 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// One setup step and how it stands (ADR-106).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SetupResultInfo {
    pub step: String,
    /// `ready` | `failed` | `pending`.
    pub status: String,
    /// The peko's one line about it: how it checked, or why it failed
    /// and what the owner must do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One tool call of a peko's first turn (ADR-104 D4), as a person reads
/// it: the tool, its action, and the one argument that says what it is
/// doing. The arguments are the tool ledger's, so secrets are redacted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SetupStepInfo {
    pub call_id: String,
    pub tool: String,
    pub line: String,
    /// `None` while the call is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// A secret on its way to the vault (ADR-116): serialized as a plain
/// string, never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct SecretText(pub String);

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(…)")
    }
}

/// A file undo left alone (ADR-117 D3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UndoSkipped {
    /// Relative to the peko's workspace when inside it.
    pub path: String,
    /// `changed since`, or why its earlier version can't be put back.
    pub why: String,
}

/// One secret request waiting for the owner (ADR-116).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SecretRequestInfo {
    /// `sec_…`
    pub id: String,
    /// `GITHUB_TOKEN`, or `notion/api_token` for an MCP slot.
    pub secret: String,
    /// `peko` or `mcp`.
    pub kind: String,
    /// What the peko needs it for.
    pub why: String,
    /// RFC 3339.
    pub created_at: String,
    /// RFC 3339; the request lapses then.
    pub expires_at: String,
}

/// One approval request waiting for the owner (ADR-078 D7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ApprovalInfo {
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
    /// RFC 3339; undecided requests lapse then.
    pub expires_at: String,
    /// `owner_task` for a task handed to the owner (ADR-100): the summary
    /// is its whole brief, and it is approved once, never *always*.
    /// Absent for a reviewed call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// `visitor_block` in a group: the group's channel id, where the owner
    /// may also take them out (ADR-133 D11, `channel_remove`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// A conversation's last failed run, as `principal_log` reports it
/// (ADR-089 D5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RunFailureInfo {
    /// RFC 3339.
    pub at: String,
    /// `peko_limit`, `provider_quota`, `provider_unreachable`, or `failed`.
    pub kind: String,
    pub message: String,
    /// The run is parked and continues on its own at this time (RFC 3339;
    /// ADR-089 D2). Absent for a failure that waiting won't fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<String>,
}

/// One person's own section of a peko's `ACCESS.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AccessPerson {
    /// The section's key: an actor address (`visitor:local:+15550100`,
    /// `user:hub:<id>`) or a group channel id.
    pub address: String,
    /// Their display name, when the runtime knows one (ignored on set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub rule: crate::security::access::Shared,
}

/// Someone with rules in a peko's `ACCESS.toml` that a sharing screen has
/// no place for, such as tags, a budget or a rule about one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AccessUnshown {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// They have the owner's clearance: they reach what the owner does.
    pub cleared: bool,
}

/// Someone a peko has talked with, who could be given a section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AccessKnown {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// One immutable, consumer-visible text message in a `PrincipalLog`
/// page — the row type of `peko log`. Lives next to the packet that
/// carries it; the dedicated chat-log store crate was retired in
/// Phase 13 (the peer DM channels are the record now).
///
/// Wire shape is unchanged from the retired chat-log row type
/// (camelCase field names, same defaults/skips).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrincipalLogMessage {
    pub schema_version: u8,
    pub id: String,
    pub sender: peko_auth::ActorRef,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// Display name of the sender when it is the peko whose log is
    /// being read (its own replies). `None` for every other actor —
    /// they render by address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    /// ADR-088 D3: files attached to the message, each `path` absolute
    /// on the runtime's host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<peko_protocol::channel::Attachment>,
    /// ADR-093: suggested replies the sender offered with the message.
    /// A client shows them only while this is the conversation's last
    /// message; a tap sends the option's text as an ordinary message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// The post's stable id (`msg_id`), the one a client names when it
    /// answers the post's questions (ADR-114). `None` on old lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg_id: Option<String>,
    /// ADR-114: questions the sender asks with the message. A client
    /// shows the card open until an answer names it or the sender asks a
    /// newer card; in a DM, also until the person posts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<peko_protocol::channel::Ask>,
    /// ADR-114: the person's answers to an earlier message's questions;
    /// `text` reads the same answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<peko_protocol::channel::Answers>,
    /// ADR-126 D6: the `msg_id` of the message this one replies to. A
    /// client quotes it above the reply, except right after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// ADR-126 D1: the emoji on the message, each with who put it there.
    /// Reactions are never rows of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<peko_channel::Reaction>,
    /// ADR-148: this row is the runtime's own notice, posted in the
    /// sender's place. A client draws it as a notice, with its own words
    /// for a code it knows and `text` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<peko_protocol::channel::Notice>,
    /// ADR-155 D3: what this message was about: a conversation of the
    /// owner's, and optionally one message in it. On the owner's message
    /// to their peko that carried `about`, and on the peko's reply to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<About>,
}

impl PrincipalLogMessage {
    #[must_use]
    pub fn new(
        sender: peko_auth::ActorRef,
        text: impl Into<String>,
        correlation_id: Option<String>,
    ) -> Self {
        Self {
            schema_version: PRINCIPAL_LOG_SCHEMA_VERSION,
            id: format!("chat_{}", uuid::Uuid::new_v4().simple()),
            sender,
            timestamp: chrono::Utc::now(),
            text: text.into(),
            correlation_id,
            sender_name: None,
            attachments: Vec::new(),
            options: Vec::new(),
            msg_id: None,
            ask: None,
            answers: None,
            reply_to: None,
            reactions: Vec::new(),
            notice: None,
            about: None,
        }
    }
}

/// Response sent from Daemon → CLI
/// A group this runtime's person is in (ADR-092 D2, ADR-150 D1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PersonGroup {
    pub channel: peko_protocol::channel::ChannelId,
    pub name: String,
    /// Never set since ADR-150 §4.4 (a group has no home); kept for
    /// clients that read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
}

/// One of this runtime's person's DMs with a peko on another runtime
/// (ADR-090, ADR-095 D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PekoDmSummary {
    /// The DM (`dm_<sha256>`) on this runtime.
    pub channel: peko_protocol::channel::ChannelId,
    /// The peko, `principal:hub:<UUID>`.
    pub peer: String,
    /// Its PekoHub ID.
    pub hub_id: String,
    /// What it is called, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The runtime it lives on (its DID).
    pub runtime: String,
}

/// One of this runtime's person's DMs with another person (ADR-095 D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PersonDmSummary {
    /// The DM (`dm_<sha256>`) on this runtime.
    pub channel: peko_protocol::channel::ChannelId,
    /// The other person, `user:hub:<account>`.
    pub peer: String,
    /// What they are called here, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// No runtime of theirs is known yet: they have not accepted, so
    /// nothing written here has reached them.
    pub waiting: bool,
}

/// A device on the account's list, as `device_list` reports it (ADR-111).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DeviceInfo {
    /// Its key as a `did:key` (a computer's runtime id).
    pub id: String,
    /// `computer` or `phone`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A phone's id at PekoHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_device_id: Option<String>,
    /// RFC 3339.
    pub added_at: String,
    /// The device that added it (itself, for the first one).
    pub added_by: String,
    /// Whether it is this computer.
    pub this: bool,
    /// RFC 3339: when a phone last asked this computer for something, or
    /// (ADR-152 D5) when PekoHub last heard from the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    /// ADR-125 D9: how another computer is reached now (`direct`,
    /// `relay`, `waiting`, `offline`). Absent for phones, this computer,
    /// and from older engines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<crate::tunnel::link::Path>,
}

/// Something about the account that waits for the owner (ADR-111 D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SecurityInfo {
    pub id: String,
    /// `owner_change`, `key_change`, `devices_reset`, `recovery_used`, or
    /// `device_removal` (ADR-152 D4: a device removed on PekoHub's website,
    /// approved to remove it from the list too, denied to keep it).
    pub kind: String,
    pub summary: String,
    pub reason: String,
    /// The peko an owner change is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peko: Option<String>,
    /// RFC 3339.
    pub created_at: String,
    /// ADR-112: the code of what it asks you to trust, to compare with
    /// its owner's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// ADR-112: a key change's code for the key trusted until now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_code: Option<String>,
}

/// ADR-153: a new device asking to join, as `device_join_requests` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DeviceJoinAskInfo {
    /// Names the ask in `device_join_answer`.
    pub request: String,
    /// How the device names itself (its word, not checked).
    pub name: String,
    /// `computer` or `phone`.
    pub kind: String,
    /// RFC 3339.
    pub asked_at: String,
}

/// ADR-153: one of the account's devices, as a sign-in waiting for
/// approval names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SignInDevice {
    pub name: String,
    /// `computer` or `phone`.
    pub kind: String,
}

/// What `device_list` answers (ADR-111).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DevicesView {
    /// `user:hub:<id>`, absent when this computer is not registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// This computer's runtime id.
    pub runtime: String,
    /// Whether this computer is on its account's devices. While it is not,
    /// `devices` is the list PekoHub shows, for reference only.
    pub on_list: bool,
    pub devices: Vec<DeviceInfo>,
    pub security: Vec<SecurityInfo>,
    /// ADR-112: the account's code, once this computer holds its list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// ADR-152 D8: PekoHub no longer knows this computer, and the owner
    /// decides here: sign in again, or remove it from this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<RemovedInfo>,
    /// ADR-151 §8 R2: the account's devices start over, from the device
    /// that asked, on `due_at`, unless one of them stops it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<ResetInfo>,
}

/// An account's reset, as its devices show it (ADR-151 §8 R2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ResetInfo {
    /// The device that asked, as PekoHub names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// RFC 3339.
    pub requested_at: String,
    /// When the list is replaced (RFC 3339).
    pub due_at: String,
    /// This computer asked for it.
    pub mine: bool,
}

/// How this computer learned PekoHub forgot it (ADR-152 D8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RemovedInfo {
    /// `forgotten`: removed on PekoHub's website, still on the person's
    /// list (signing in again needs only the browser). `off_list`: another
    /// device took it off the list (signing in again needs a code).
    pub how: String,
    /// RFC 3339.
    pub at: String,
}

/// The person's read state in one conversation (ADR-108 D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChannelReadInfo {
    pub channel: peko_protocol::channel::ChannelId,
    /// `dm` or `group`.
    pub kind: peko_protocol::channel::ConversationKind,
    /// A DM's other member, so a client can tell which conversation this
    /// is (a peko by `local_id` or `hub_id`, a person by `hub_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<peko_channel::ActorInfo>,
    /// Posts after the mark that the person did not write.
    pub unread: usize,
    /// The newest post the person has seen, by `msg_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<String>,
    /// When the newest post was written, by anyone (RFC 3339, as the
    /// post's own `at`): what a chat list sorts by. Absent in a
    /// conversation with no post yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<String>,
    /// ADR-155 D1: the revision of the conversation's annotations. It
    /// goes up by one with every annotation written, replaced or
    /// removed; a client that shows them reads `channel_annotations`
    /// again when it differs from the one it holds. Absent (0) while
    /// none was ever written.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub annotations_rev: u64,
    /// ADR-155 D4: the peko sitting in on this conversation, and whose
    /// messages start its turns. Absent when none does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sit_in: Option<ChannelSitInInfo>,
}

/// The peko sitting in on a conversation (ADR-155 D4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChannelSitInInfo {
    pub peko: SitInPeko,
    /// `others` or `all`.
    pub on: String,
}

/// A peko of this computer's person, by local id and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SitInPeko {
    pub local_id: String,
    pub name: String,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type")]
pub enum ResponsePacket {
    /// Streaming text chunk
    #[serde(rename = "text")]
    Text {
        request_id: u64,
        /// Sequence number for ordering (per-request, monotonic)
        seq: u32,
        chunk: String,
    },

    /// Synchronous tool-execution result (ADR-061 phase 1) — the reply
    /// to `RequestPacket::ExecuteTool`. Carries the F37 funnel triplet
    /// (`tool_result_from_hook`): `content` is the display string the
    /// agentic loop would feed the model, `result` the structured
    /// value, and `success` is false for tool errors AND
    /// capability-gate denials alike (the fail-closed path surfaces as
    /// data, not a transport error). Payloads that would exceed the
    /// datagram budget arrive with `truncated: true`, `content` clipped
    /// to fit (marker appended) and `result` dropped to null.
    #[serde(rename = "tool_executed")]
    ToolExecuted {
        request_id: u64,
        content: String,
        result: serde_json::Value,
        success: bool,
        truncated: bool,
    },

    /// Final success/failure marker
    #[serde(rename = "done")]
    Done {
        request_id: u64,
        success: bool,
        error: Option<String>,
    },

    /// Error response
    #[serde(rename = "error")]
    Error { request_id: u64, message: String },

    /// Ping response
    #[serde(rename = "pong")]
    Pong {
        request_id: u64,
        uptime_secs: u64,
        version: String,
    },

    /// Heartbeat — sent during long streams so CLI can detect dead daemon
    #[serde(rename = "heartbeat")]
    Heartbeat { request_id: u64 },

    /// Shutdown acknowledgement
    #[serde(rename = "shutting_down")]
    ShuttingDown { request_id: u64 },

    /// Cron job list response
    // 2026-08-25: cron is an internal principal tool. The legacy
    // `CronList` / `CronAdded` / `CronRemoved` IPC response variants
    // were retired; principals interact with Cron actions through the
    // unfiltered tool catalog and the agentic-loop funnel.

    // ─── PR-2c: channel IPC response variants ────────────────────
    // Mirror the seven `RequestPacket::Channel*` variants 1:1.

    /// Channel created — returns the new `ChannelId`.
    #[serde(rename = "channel_created")]
    ChannelCreated {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
    },

    /// Invite acknowledged. ADR-049 Phase 1: the invitee is
    /// `ActorRef`-typed (a principal or a `user:<id>` user).
    #[serde(rename = "channel_invited")]
    ChannelInvited {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        invitee: peko_subject::ActorRef,
    },

    /// Post acknowledged — returns the new task id.
    #[serde(rename = "channel_posted")]
    ChannelPosted {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        task_id: String,
    },

    /// A message was kept to be sent later, or a waiting one changed.
    #[serde(rename = "scheduled_saved")]
    ScheduledSaved {
        request_id: u64,
        message: ScheduledMessage,
    },

    /// The messages waiting to be sent, soonest first.
    #[serde(rename = "scheduled_list_result")]
    ScheduledListResult {
        request_id: u64,
        messages: Vec<ScheduledMessage>,
    },

    /// Peek result — full event list since the requested cursor.
    #[serde(rename = "channel_peek_result")]
    ChannelPeekResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        events: Vec<peko_protocol::channel::ChannelEvent>,
        /// Line-number ids parallel to `events` (the source line each
        /// event was read from). Lets watch-style consumers advance a
        /// `since` cursor precisely instead of re-reading the whole
        /// log on every poll. Empty when the serving daemon predates
        /// the field.
        #[serde(default)]
        event_ids: Vec<String>,
        /// Tail reads only: true when the log holds events older than
        /// the first returned one (page further back with `before`).
        #[serde(default)]
        has_more: bool,
        /// ADR-095 D1: this computer's copy of the person's DM with a
        /// remote peko doesn't reach the conversation's first post yet,
        /// so older posts may be read from the peko's copy
        /// (`channel_history_older`). False for every other channel and
        /// once the copy is complete.
        #[serde(default)]
        older_elsewhere: bool,
        /// Search mode only: the oldest line the scan examined. Pass
        /// back as `before` to continue searching older history.
        /// `None` when the scan reached the top of the log.
        #[serde(default)]
        resume_before: Option<String>,
        /// ADR-126 D1: the reactions on the returned posts, by `msg_id`
        /// (posts with none are left out). Reaction posts stay in
        /// `events`, so a cursor still advances past them; a client shows
        /// them on their message, not as messages
        /// (`ChannelEvent::is_message`).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        reactions: std::collections::BTreeMap<String, Vec<peko_channel::Reaction>>,
    },

    /// PR-2b: one event in a `ChannelEventsWatch` stream. The daemon
    /// emits one of these per event — first replaying events from the
    /// `since` cursor, then forwarding new events as they arrive. The
    /// stream closes with `Done { request_id }` when the client
    /// disconnects or the daemon shuts down.
    #[serde(rename = "channel_event_received")]
    ChannelEventReceived {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        event: peko_protocol::channel::ChannelEvent,
    },

    /// Members list. ADR-049 Phase 1: members are `ActorRef`-typed
    /// (principals and users).
    #[serde(rename = "channel_members_result")]
    ChannelMembersResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        members: Vec<peko_subject::ActorRef>,
        /// P1.2 attribution: per-member runtime provenance (`runtime_id
        /// = None` for local members). Default empty so pre-PR-3b
        /// consumers that don't read this field see no change to the
        /// wire shape.
        #[serde(default)]
        member_provenance: Vec<peko_protocol::channel::MemberProvenance>,
    },

    /// List of channels where the principal is a member.
    #[serde(rename = "channel_list_result")]
    ChannelListResult {
        request_id: u64,
        principal: peko_subject::PrincipalId,
        channels: Vec<peko_protocol::channel::ChannelId>,
    },

    /// Leave acknowledged — `principal` is no longer a member of
    /// `channel`.
    #[serde(rename = "channel_left")]
    ChannelLeft {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        principal: peko_subject::PrincipalId,
    },

    /// Response to a `ChannelLeave` without `principal_name`: the
    /// caller (`member`) left the group.
    #[serde(rename = "channel_member_left")]
    ChannelMemberLeft {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        member: peko_subject::ActorRef,
        /// Never set since ADR-150 §4.4 (no computer is asked to remove
        /// someone; the link is signed where they are removed); kept for
        /// clients that read it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        asked_home: bool,
    },

    /// Shared-tier pin acknowledged. `shared_path` is the absolute
    /// Shared root the channel directory was copied to. The Runtime
    /// source dir remains (COPY semantics — see PR-3d plan).
    /// Response to `ChannelInfo`.
    #[serde(rename = "channel_info_result")]
    ChannelInfoResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        kind: peko_protocol::channel::ConversationKind,
        name: String,
        members: Vec<peko_subject::ActorRef>,
        /// The member pekos hosted on this runtime and their wake
        /// policy. A DM's is always `human`; a group binding not yet
        /// written reads as the group default, `mention`.
        pekos: Vec<ChannelPekoWake>,
        /// A group's home and PekoHub registration (ADR-092 D1/D5).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<ChannelGroupSummary>,
        /// Everyone in it, once each, with their names: the members here,
        /// those reached through other runtimes, and the creator. Every
        /// form a member appears as (in the roster or as a post's author)
        /// is one of their `aliases`, so a reader names them all.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        people: Vec<ChannelPerson>,
        /// When the group (or DM) began: the home's time, not when this
        /// copy was made (ADR-092 D1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },

    /// Response to `ChannelPersonGroups` (ADR-092 D2).
    #[serde(rename = "channel_person_groups_result")]
    ChannelPersonGroupsResult {
        request_id: u64,
        groups: Vec<PersonGroup>,
    },

    /// Response to `ChannelGroupJoin` (ADR-092 D5): the request is on its
    /// way to the group's home.
    #[serde(rename = "channel_group_joined")]
    ChannelGroupJoined {
        request_id: u64,
        channel: String,
        name: String,
    },

    /// Response to `ChannelGroupRegister` (ADR-092 D5).
    #[serde(rename = "channel_group_registered")]
    ChannelGroupRegistered {
        request_id: u64,
        channel: String,
        /// The group's PekoHub ID, a bare number.
        id: String,
        /// Its page on the website.
        page: String,
        visibility: String,
    },

    /// Response to `AccessShow` (ADR-134 D15).
    #[serde(rename = "access_shown")]
    AccessShown {
        request_id: u64,
        principal_name: String,
        matrix: serde_json::Value,
    },

    /// Response to `AccessSet` / `AccessUndo` (ADR-134 D11): `applied`
    /// is the log id of what was applied; `needs_confirm` with `risks`
    /// when nothing was, for want of the owner's confirm.
    #[serde(rename = "access_set_result")]
    AccessSetResult {
        request_id: u64,
        principal_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        applied: Option<String>,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        risks: Vec<String>,
        #[serde(default)]
        needs_confirm: bool,
    },

    /// Response to `ChannelGroupLink` (ADR-092 D5): the new link and its
    /// expiry (RFC 3339), or how many links `revoke` stopped.
    #[serde(rename = "channel_group_link_result")]
    ChannelGroupLinkResult {
        request_id: u64,
        channel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revoked: Option<usize>,
    },

    /// Response to `ChannelInvitations` (ADR-092 D2).
    #[serde(rename = "channel_invitations_result")]
    ChannelInvitationsResult {
        request_id: u64,
        invitations: Vec<peko_channel::GroupInvitation>,
    },

    /// Response to `ChannelPekoModels` (ADR-097 D1): the host's enabled
    /// models, by configured id and name; empty when the host offers none
    /// to this person.
    #[serde(rename = "channel_peko_models_result")]
    ChannelPekoModelsResult {
        request_id: u64,
        models: Vec<crate::tunnel::PekoModel>,
    },

    /// Response to `ChannelPekoApprovals` (ADR-099 D1): the requests
    /// waiting on the peko's host, oldest first, as `approval_list`
    /// reports them; empty when the host shows this person none.
    #[serde(rename = "channel_peko_approvals_result")]
    ChannelPekoApprovalsResult {
        request_id: u64,
        approvals: Vec<ApprovalInfo>,
    },

    /// Response to `ChannelHistoryOlder` (ADR-091 D4): posts, oldest
    /// first, and whether older ones remain on the host.
    #[serde(rename = "channel_history_page")]
    ChannelHistoryPage {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        events: Vec<peko_protocol::channel::ChannelEvent>,
        has_more: bool,
    },

    /// Response to `ChannelOpenRemoteDm` (ADR-090 D2).
    #[serde(rename = "channel_remote_dm_opened")]
    ChannelRemoteDmOpened {
        request_id: u64,
        /// The DM (`dm_<sha256>`) on this runtime.
        channel: peko_protocol::channel::ChannelId,
        /// The peko's address, `principal:hub:<UUID>`.
        peer: String,
        hub_id: String,
        /// The peko's name, when PekoHub gave one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Whether this request created the DM.
        created: bool,
    },

    /// Response to `ChannelOpenPersonDm`, and to accepting a DM request
    /// (ADR-095 D6).
    #[serde(rename = "channel_person_dm_opened")]
    ChannelPersonDmOpened {
        request_id: u64,
        /// The DM (`dm_<sha256>`) on this runtime.
        channel: peko_protocol::channel::ChannelId,
        /// The other person, `user:hub:<account>`.
        peer: String,
        /// Whether this request created the DM here.
        created: bool,
    },

    /// Response to `ChannelPersonDms` (ADR-095 D6).
    #[serde(rename = "channel_person_dms_result")]
    ChannelPersonDmsResult {
        request_id: u64,
        dms: Vec<PersonDmSummary>,
    },

    /// Response to `ChannelPekoDms`.
    #[serde(rename = "channel_peko_dms_result")]
    ChannelPekoDmsResult {
        request_id: u64,
        dms: Vec<PekoDmSummary>,
    },

    /// Response to `ChannelDmRequests` (ADR-095 D6).
    #[serde(rename = "channel_dm_requests_result")]
    ChannelDmRequestsResult {
        request_id: u64,
        requests: Vec<peko_channel::DmRequest>,
    },

    /// Response to `ChannelBlockPerson` / `ChannelBlocked`: everyone
    /// blocked now, `user:hub:<account>`.
    #[serde(rename = "channel_blocked_people")]
    ChannelBlockedPeople {
        request_id: u64,
        people: Vec<String>,
        /// What each is called here, when known (their request named
        /// them).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        names: std::collections::BTreeMap<String, String>,
    },

    /// Response to `ChannelBoard` (ADR-101): the board's items worth
    /// showing (everything not done, and what was done in the last day),
    /// in the order they were added. Each item carries its full `id` and
    /// its `short` reference.
    /// Response to `ChannelUndelivered`: undelivered posts by `msg_id`,
    /// oldest first; empty when everything arrived.
    #[serde(rename = "channel_undelivered_result")]
    ChannelUndeliveredResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        msg_ids: Vec<String>,
    },

    #[serde(rename = "channel_board_result")]
    ChannelBoardResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        items: Vec<serde_json::Value>,
    },

    /// Response to `DeviceAdd` (ADR-111 D3): the code to show
    /// (`ABCD-EFGH-JKMN`), and the same as QR text. Shown on this
    /// computer's screen and nowhere else.
    #[serde(rename = "device_code_shown")]
    DeviceCodeShown {
        request_id: u64,
        code: String,
        qr: String,
        /// RFC 3339.
        expires_at: String,
    },

    /// Response to `DeviceJoinRequests` (ADR-153 D3).
    #[serde(rename = "device_join_requests_result")]
    DeviceJoinRequestsResult {
        request_id: u64,
        requests: Vec<DeviceJoinAskInfo>,
        /// Asks are not shown here for this many more seconds, after
        /// numbers that didn't match (ADR-153 D2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paused_secs: Option<u64>,
    },

    /// Response to `DeviceJoinAnswer` (ADR-153 D2): the name of the device
    /// that joined, or none after *Not me*.
    #[serde(rename = "device_join_answered")]
    DeviceJoinAnswered {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        joined: Option<String>,
    },

    /// Response to `RecoveryKeyMake` (ADR-151 D3): the new recovery key,
    /// 13 groups of four. Shown once; nothing here keeps it.
    #[serde(rename = "recovery_key_made")]
    RecoveryKeyMade { request_id: u64, key: String },

    /// Response to `DeviceList` (ADR-111), oldest device first.
    #[serde(rename = "device_list_result")]
    DeviceListResult {
        request_id: u64,
        #[serde(flatten)]
        view: DevicesView,
    },

    /// Response to the `lending_*` requests (ADR-145 D11): `computer`,
    /// `id`, `lent` (`[{peko, name, host, tools, roots, ask}]`),
    /// `waiting`, `recent`, `lent_to_mine`, `pekos` (the account's pekos
    /// on other computers), `file`, and `log` when asked for.
    #[serde(rename = "lending_result")]
    LendingResult {
        request_id: u64,
        body: serde_json::Value,
    },

    #[serde(rename = "community_hosting_result")]
    CommunityHostingResult {
        request_id: u64,
        reachable: bool,
        pekos: Vec<HostedPeko>,
        /// `public` or `invite_only`, when PekoHub could be reached.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        access: Option<String>,
        /// Whether the community takes pekos, when PekoHub could be reached.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pekos_allowed: Option<bool>,
    },

    /// Response to `NetworkStatus` and `NetworkSettingsSet` (ADR-125 D9).
    #[serde(rename = "network_status_result")]
    NetworkStatusResult {
        request_id: u64,
        #[serde(flatten)]
        status: crate::tunnel::link::NetworkStatus,
    },

    /// Response to `IdentityCode` (ADR-112).
    #[serde(rename = "identity_code_result")]
    IdentityCodeResult {
        request_id: u64,
        of: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },

    /// Response to `ChannelMarkRead` (ADR-108 D5): whether the mark
    /// moved (`false` when it already covered that post, or the post has
    /// not arrived here yet).
    #[serde(rename = "channel_read_marked")]
    ChannelReadMarked {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        moved: bool,
    },

    /// Response to `ChannelReadState` (ADR-108 D5).
    #[serde(rename = "channel_read_state_result")]
    ChannelReadStateResult {
        request_id: u64,
        channels: Vec<ChannelReadInfo>,
    },

    /// Response to `ChannelActivity` (ADR-140 D4): each peko answering,
    /// with its conversation, phase and when its turn began. `typing`
    /// (ADR-161 D3), only when asked for: the people and pekos typing in
    /// the person's conversations, never the person, in the order they
    /// started.
    #[serde(rename = "channel_activity_result")]
    ChannelActivityResult {
        request_id: u64,
        channels: Vec<peko_channel::AnsweringEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        typing: Option<Vec<peko_channel::TypingEntry>>,
    },

    /// Response to `ChannelTyping` (ADR-161 D3).
    #[serde(rename = "channel_typing_result")]
    ChannelTypingResult { request_id: u64, accepted: bool },

    /// Response to `TypingSettings` and `TypingSettingsSet` (ADR-161 D3):
    /// the person's PekoHub account (`user:hub:<id>`, `None` when this
    /// computer is used without one) and whether typing is shown.
    #[serde(rename = "typing_settings_result")]
    TypingSettingsResult {
        request_id: u64,
        account: Option<String>,
        enabled: bool,
    },

    /// Response to `ChannelSitIn` and `ChannelSitInSet` (ADR-155 D4): the
    /// peko sitting in on the conversation (absent when none does), `on`
    /// (`others`, `all`, or `off` when none does) and the owner's words.
    #[serde(rename = "channel_sit_in_result")]
    ChannelSitInResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peko: Option<SitInPeko>,
        on: String,
        brief: String,
    },

    /// Response to `ChannelAnnotations` (ADR-155 D1): the conversation's
    /// annotations, oldest first, and their revision.
    #[serde(rename = "channel_annotations_result")]
    ChannelAnnotationsResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        rev: u64,
        annotations: Vec<peko_channel::Annotation>,
    },

    /// Response to `ChannelAnnotate` (ADR-155 D1): the annotation as
    /// stored, or the one removed (both absent when there was none to
    /// remove), and the revision after the change.
    #[serde(rename = "channel_annotated")]
    ChannelAnnotated {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        rev: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        annotation: Option<peko_channel::Annotation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        removed: Option<peko_channel::Annotation>,
    },

    /// Response to `ChannelSetWake`: the policy now stored.
    #[serde(rename = "channel_wake_set")]
    ChannelWakeSet {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        principal_name: String,
        wake: peko_channel::WakePolicy,
    },

    /// Response to `ChannelWakes` (ADR-128 D6): the limits on wakes by
    /// other pekos (`"60"`, or `"none"`), what is spent in the rolling
    /// hour and day, how many posts are held, and when the limit next has
    /// room (RFC 3339; absent when it has room now or never will).
    #[serde(rename = "channel_wakes_result")]
    ChannelWakesResult {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        principal_name: String,
        per_hour: String,
        per_day: String,
        spent_hour: u32,
        spent_day: u32,
        held: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        free_at: Option<String>,
    },

    /// Response to `VisitorBlockSet` / `VisitorBlockList` (ADR-133 D5):
    /// the peko's stops, newest first, each as `principal::stops::Stop`
    /// with its request `id` (the owner's card) and whether it `holds`.
    #[serde(rename = "visitor_blocks_result")]
    VisitorBlocksResult {
        request_id: u64,
        principal_name: String,
        stops: Vec<serde_json::Value>,
    },

    #[serde(rename = "channel_pinned_to_shared")]
    ChannelPinnedToShared {
        request_id: u64,
        channel: peko_protocol::channel::ChannelId,
        shared_path: String,
    },

    /// Quota status snapshot (F18). Carries the principal's live
    /// `QuotaState` — used counters, configured limits (via the
    /// cycle), and the current window's start/end timestamps.
    /// Returned for `QuotaGet`, `QuotaSet`, and `QuotaReset`.
    #[serde(rename = "quota_status")]
    QuotaStatus {
        request_id: u64,
        state: peko_quota::QuotaState,
        /// The principal's effective `QuotaConfig`. Mirrors the
        /// `state.cycle` and exposes the configured limits so the
        /// CLI can render "1000 / 5000 input tokens" without a
        /// second round-trip.
        config: peko_quota::QuotaConfig,
    },

    /// The answer to `UsageReport` (ADR-141 D3): one row per group,
    /// sorted by estimated cost then tokens, and the range's total.
    /// `estimated_before` is set when the range starts before this
    /// computer began recording: earlier figures were read from
    /// conversation logs, or there are none.
    #[serde(rename = "usage_report_result")]
    UsageReportResult {
        request_id: u64,
        rows: Vec<crate::usage::report::UsageRow>,
        total: crate::usage::report::UsageRow,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        estimated_before: Option<chrono::DateTime<chrono::Utc>>,
    },

    /// Cron job run started response
    // 2026-08-25: retired along with the rest of the cron IPC surface.

    /// Audit log query response (ADR-046). Returns up to `limit`
    /// audit events (newest first) that match the optional filters
    /// passed to the corresponding `AuditQuery` request. Events
    /// come from the in-memory ring buffer; the CLI's `peko audit
    /// tail` reads the JSONL file directly for cross-session
    /// history.
    #[serde(rename = "audit_events")]
    AuditEvents {
        request_id: u64,
        /// Newest-first list of audit events matching the query.
        /// `AuditEvent` is re-exported here (not imported) so the
        /// wire shape is owned by this file and the CLI / desktop
        /// can deserialize without pulling in the observability
        /// crate directly. Field shape matches `peko-observability`'s
        /// `AuditEvent` — see `audit_event_wire_schema_v1` in
        /// the daemon test suite for the canonical contract.
        entries: Vec<peko_observability::AuditEvent>,
    },

    /// Agent list response — retired in the principal-as-single-actor
    /// migration (audit C1). Replaced by `PrincipalList` below.

    /// Principal list response — the post-migration actor surface.
    /// Replaces the legacy `AgentList` response shape; see audit C1.
    #[serde(rename = "principal_list")]
    PrincipalList {
        request_id: u64,
        principals: Vec<crate::principal::PrincipalSummary>,
    },

    /// Principal get response — single Principal summary by name.
    #[serde(rename = "principal_get")]
    PrincipalGet {
        request_id: u64,
        principal: Option<crate::principal::PrincipalSummary>,
    },

    /// Result of `PrincipalCreate`. Returns the new principal's
    /// summary so the caller can render it without a follow-up
    /// `PrincipalList`. Past-tense pairing with `PrincipalCreate`.
    #[serde(rename = "principal_created")]
    PrincipalCreated {
        request_id: u64,
        principal: crate::principal::PrincipalSummary,
    },

    /// Result of `PrincipalUpdate`. Echoes the updated principal's
    /// summary so the caller can refresh its local state without a
    /// follow-up `PrincipalGet`.
    #[serde(rename = "principal_updated")]
    PrincipalUpdated {
        request_id: u64,
        principal: crate::principal::PrincipalSummary,
    },

    /// Result of `PrincipalRename` (ADR-142): the peko as it is now, and
    /// the name it had.
    #[serde(rename = "principal_renamed")]
    PrincipalRenamed {
        request_id: u64,
        old_name: String,
        principal: crate::principal::PrincipalSummary,
    },

    /// Result of `PrincipalRemove`. `removed` is `true` when the
    /// principal existed and was deleted; idempotent removes return
    /// `false`.
    #[serde(rename = "principal_removed")]
    PrincipalRemoved {
        request_id: u64,
        name: String,
        removed: bool,
    },

    /// ADR-137: a picture, for `avatar_get` and `avatar_prepare`.
    /// `image` is standard base64 of the bytes; `hash` names them.
    #[serde(rename = "avatar_picture")]
    AvatarPicture {
        request_id: u64,
        hash: String,
        content_type: String,
        image: String,
    },

    /// Result of `PrincipalReload`. `loaded` is `true` when the
    /// principal was newly loaded from disk; `false` when it was
    /// already in the daemon's manager (idempotent no-op).
    #[serde(rename = "principal_loaded")]
    PrincipalLoaded {
        request_id: u64,
        name: String,
        loaded: bool,
    },

    /// Result of `CredentialList`. One row per provider id that the
    /// vault knows about, regardless of whether a key is currently
    /// stored — the desktop paints "Key set" vs "No key" from
    /// `has_key`. Past-tense pairing with `CredentialList`.
    ///
    /// Field names mirror the desktop's `CredentialRow`
    /// (`peko-desktop/src-tauri/src/commands/settings.rs:287`) so
    /// the Tauri command's projection is a no-op rename.
    #[serde(rename = "credentials_listed")]
    CredentialsListed {
        request_id: u64,
        providers: Vec<CredentialRow>,
    },

    /// Reply to [`RequestPacket::ModelTest`]. Carries the
    /// structured outcome so the UI can render latency + reason
    /// without re-parsing strings. `tested_at` is an ISO-8601 UTC
    /// stamp the validator computes at response-build time so
    /// callers don't have to read the daemon's wall clock.
    #[serde(rename = "model_tested")]
    ModelTested {
        request_id: u64,
        id: String,
        ok: bool,
        message: String,
        latency_ms: u32,
        http_status: Option<u16>,
        model_used: Option<String>,
        tested_at: String,
    },

    /// Reply to [`RequestPacket::CredentialSet`]. The vault write
    /// has already succeeded (or surfaced an error via
    /// [`ResponsePacket::Error`]) by the time this is sent. The
    /// `id` echo lets the desktop update its local UI without
    /// re-issuing a `credential_list` round-trip.
    ///
    /// `rewired_models` (PR 3 / `feature/model-first-config`):
    /// count of catalog entries that were rebound from the
    /// previous credential id (passed via
    /// `CredentialSet::replace_on`) to this new id. Zero on a plain
    /// set; the CLI's `--replace-on` flow surfaces this count so
    /// the user sees "Rewired N models: …" without a follow-up
    /// `model list` round-trip.
    #[serde(rename = "credential_set_done")]
    CredentialSetDone {
        request_id: u64,
        id: String,
        #[serde(default)]
        rewired_models: u32,
    },

    /// Reply to [`RequestPacket::CredentialDelete`]. See
    /// [`ResponsePacket::CredentialSetDone`] for the same notes on
    /// the success/error split.
    ///
    /// `broken_references` (PR 3 / `feature/model-first-config`):
    /// count of catalog entries that pointed at this credential
    /// and were detached (`credential_id = null`) before the
    /// delete. Zero on a normal delete; non-zero on a `--force`
    /// delete. The CLI surfaces this count so the user sees
    /// "Removed credential. Detached N model(s)." without a
    /// follow-up `model list` round-trip.
    #[serde(rename = "credential_deleted")]
    CredentialDeleted {
        request_id: u64,
        id: String,
        #[serde(default)]
        broken_references: u32,
    },

    /// Reply to [`RequestPacket::ChatgptSignInStart`]: open `url` in a
    /// browser; ask about `flow_id` with `chatgpt_sign_in_status`.
    #[serde(rename = "chatgpt_sign_in_started")]
    ChatgptSignInStarted {
        request_id: u64,
        flow_id: String,
        url: String,
    },

    /// Reply to `chatgpt_sign_in_status` and `chatgpt_sign_in_cancel`.
    #[serde(rename = "chatgpt_sign_in_state")]
    ChatgptSignInState {
        request_id: u64,
        flow_id: String,
        state: PlanSignInState,
    },

    /// Reply to [`RequestPacket::CredentialGet`]. Carries the full
    /// record (id, namespace, name, kind, metadata, timestamps)
    /// but never the secret material.
    #[serde(rename = "credential_got")]
    CredentialGot {
        request_id: u64,
        credential: Credential,
    },

    /// Reply to [`RequestPacket::CredentialGetMaterial`]. The only
    /// IPC path that returns the secret material. Audit-logged at
    /// INFO with the caller's reason and the credential id.
    #[serde(rename = "credential_material")]
    CredentialMaterial {
        request_id: u64,
        id: String,
        material: String,
    },

    /// Reply to [`RequestPacket::BindingList`] and
    /// [`RequestPacket::BindingGet`]. Carries the binding map; for
    /// `BindingList` `bindings` is the full map, for `BindingGet`
    /// it's a one-element map or empty when no binding exists.
    #[serde(rename = "bindings_listed")]
    BindingsListed {
        request_id: u64,
        bindings: Vec<RotationBindingWire>,
    },

    /// Reply to [`RequestPacket::BindingSet`]. The vault write has
    /// already succeeded by the time this is sent.
    #[serde(rename = "binding_set_done")]
    BindingSetDone { request_id: u64, key: String },

    /// Reply to [`RequestPacket::BindingDelete`].
    #[serde(rename = "binding_deleted")]
    BindingDeleted { request_id: u64, key: String },

    /// System status response
    #[serde(rename = "system_status")]
    SystemStatus {
        request_id: u64,
        version: String,
        uptime_secs: u64,
        degraded: bool,
        instance_count: u64,
        ready: bool,
    },

    /// System doctor response
    #[serde(rename = "system_doctor")]
    SystemDoctor {
        request_id: u64,
        checks: Vec<DoctorCheck>,
        passed: u32,
        failed: u32,
        warnings: u32,
    },

    /// Model list response
    #[serde(rename = "model_list")]
    ModelList {
        request_id: u64,
        models: Vec<ModelSummary>,
    },

    /// Model catalog reload response. Reports the post-reload entry
    /// counts so the CLI can confirm what was reloaded.
    #[serde(rename = "model_reloaded")]
    ModelReloaded {
        request_id: u64,
        models_count: usize,
        keys_count: usize,
    },

    /// Result of `ModelTemplates`. One row per built-in
    /// preset. The desktop uses this to populate the
    /// "Add Model" modal's preset picker; the picker is
    /// read-only at runtime, so we ship the whole list in one
    /// round-trip rather than paginating.
    #[serde(rename = "model_templates")]
    ModelTemplates {
        request_id: u64,
        presets: Vec<ModelPresetInfo>,
    },

    /// Result of `ModelDiscover`: the chat models the endpoint lists,
    /// in its order. A failure (a refused key, an unreachable
    /// endpoint) is a `ResponsePacket::Error`.
    ///
    /// `details` has one row per id in `models`, same order: what the
    /// endpoint's list says about the model and what models.dev
    /// suggests. Older clients read `models` only.
    #[serde(rename = "models_discovered")]
    ModelsDiscovered {
        request_id: u64,
        models: Vec<String>,
        #[serde(default)]
        details: Vec<DiscoveredModelWire>,
    },

    /// Result of `ProviderList`, bundled entries first.
    #[serde(rename = "provider_list_result")]
    ProviderListResult {
        request_id: u64,
        providers: Vec<ProviderInfo>,
    },

    /// Result of `ModelBalance`. Every part is absent when nothing is
    /// known: an endpoint that reports no limits, a provider with no
    /// balance to ask.
    #[serde(rename = "model_balance_result")]
    ModelBalanceResult {
        request_id: u64,
        id: String,
        /// What the provider says is left on the account.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        balance: Option<ModelBalanceWire>,
        /// Why the balance could not be read, when it was asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        balance_error: Option<String>,
        /// The rate limits the model's last reply reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limits: Option<ModelLimitsWire>,
    },

    /// Result of `ModelAdd`. Returns the catalog-summary view
    /// (`ModelSummary`) of the newly-inserted entry so the desktop
    /// can refresh its model list without a follow-up list call.
    #[serde(rename = "model_added")]
    ModelAdded {
        request_id: u64,
        model: ModelSummary,
    },

    /// Result of `ModelUpdate`. Returns the catalog-summary view
    /// of the merged entry so the desktop can refresh the model
    /// list and the edit modal without a follow-up call.
    #[serde(rename = "model_updated")]
    ModelUpdated {
        request_id: u64,
        model: ModelSummary,
    },

    /// Result of `ModelRemove`. `removed` is `true` when an entry
    /// was actually deleted; idempotent removes return `false`.
    #[serde(rename = "model_removed")]
    ModelRemoved {
        request_id: u64,
        id: String,
        removed: bool,
    },

    /// System clean response
    #[serde(rename = "system_cleaned")]
    SystemCleaned {
        request_id: u64,
        cleaned: Vec<String>,
        bytes_freed: u64,
    },

    // ── Runtime (ADR-032) ──
    #[serde(rename = "runtime_id")]
    RuntimeId { request_id: u64, did: String },
    #[serde(rename = "runtime_info")]
    RuntimeInfo {
        request_id: u64,
        metadata: RuntimeMetadataResponse,
    },

    /// `RuntimeRegister` succeeded.
    #[serde(rename = "runtime_registered")]
    RuntimeRegistered {
        request_id: u64,
        hub: String,
        runtime_did: String,
        /// The Hub account the runtime and its local user now belong to.
        account: String,
    },

    /// ADR-152 D3: this computer is removed from its person's account;
    /// `local_only` are the pekos that went local-only.
    #[serde(rename = "computer_removed")]
    ComputerRemoved {
        request_id: u64,
        #[serde(default)]
        local_only: Vec<String>,
    },

    /// ADR-151 D2: where a sign-in stands. `state` is `signed_in`,
    /// `needs_code`, `needs_decision` (with `pekos`), ADR-153
    /// `needs_approval` (with `number` and `devices`, or `ended`), or
    /// ADR-151 §8 `starting_over` (with `due_at`).
    #[serde(rename = "account_sign_in_state")]
    AccountSignInState {
        request_id: u64,
        state: String,
        /// The account signing in, its UUID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        /// Its handle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<String>,
        /// `needs_decision`: how many pekos the folder has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pekos: Option<u32>,
        /// ADR-151 §8 `starting_over`: when the list is replaced (RFC 3339).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<String>,
        /// ADR-153 `needs_approval`: the number to enter on another device.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<String>,
        /// ADR-153 `needs_approval`: the account's devices that can approve.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        devices: Vec<SignInDevice>,
        /// ADR-153 `needs_approval`: the ask is over, and why.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended: Option<String>,
        /// The folder's pekos were paused: start the engine again so
        /// everything paused with them starts too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        restart: bool,
    },

    /// A page list, local review or confirmed change. No upload URLs or file bytes.
    #[serde(rename = "page_result")]
    PageResult {
        request_id: u64,
        result: serde_json::Value,
    },

    /// `SeedPublish` succeeded: the seed is on PekoHub as
    /// `<owner>/<name>@<version>`.
    #[serde(rename = "seed_published")]
    SeedPublished {
        request_id: u64,
        /// The person's handle it was published under.
        owner: String,
        name: String,
        version: String,
        /// `sha256:<hex>` of the seed text.
        digest: String,
        /// The seed's page on the PekoHub website.
        web_url: String,
    },

    // ── Tunnel (ADR-035) ──
    #[serde(rename = "tunnel_status")]
    TunnelStatus {
        request_id: u64,
        configured: bool,
        daemon_running: bool,
        connected: bool,
        /// The hub this runtime is registered with (`https://pekohub.ai`);
        /// absent when unregistered, and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub_url: Option<String>,
        /// The Hub account the local user is linked to (ADR-081 D3), as
        /// its UUID: the local user is also `user:hub:<account>`. Absent
        /// when unregistered, and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        /// That account's name as Hub gave it at registration (its
        /// display name, else its handle).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_name: Option<String>,
        /// What this computer's person is called (ADR-124): their PekoHub
        /// name when signed in, else the name they chose here, else their
        /// login name on this computer (neither of which crosses
        /// PekoHub). Absent from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person_name: Option<String>,
        /// Their PekoHub handle, while signed in (ADR-124).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person_handle: Option<String>,
        /// Their picture here: one they chose (a garden preset or
        /// `img:<hash>`, which `avatar_get` serves), else a preset picked
        /// for them at random. Absent from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person_avatar: Option<String>,
        /// Whether they chose `person_avatar`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        person_avatar_chosen: bool,
        /// The bio they wrote here.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person_bio: Option<String>,
        /// ADR-125: how this computer connects (`pekohub`, `automatic`,
        /// `direct`). Absent from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<crate::common::types::config::Connection>,
        /// ADR-151 D7: the folder's person signed out; its pekos are
        /// paused until they sign in again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        signed_out: bool,
    },

    /// Comprehensive daemon status payload (issue #8). Includes tunnel
    /// health snapshot suitable for `peko daemon status --json`.
    ///
    /// `mode` is added by the engine-adoption work (ADR-043): clients
    /// like `peko-desktop`'s SidecarSupervisor use it to detect when a
    /// foreign daemon (CLI-launched or another sidecar) is already
    /// holding the IPC socket, instead of trying to spawn a competing
    /// child. `#[serde(default)]` makes the field forward+backward
    /// compatible: old clients ignore it, old daemons omit it.
    #[serde(rename = "status")]
    Status {
        request_id: u64,
        uptime_secs: u64,
        version: String,
        tunnel_state: String,
        tunnel_reconnect_attempts: u32,
        tunnel_last_error: Option<String>,
        degraded: bool,
        #[serde(default)]
        mode: Option<crate::daemon::LaunchMode>,
    },

    // ── Auth management (ADR-034) ──
    #[serde(rename = "auth_api_key_created")]
    AuthApiKeyCreated {
        request_id: u64,
        key_id: String,
        full_key: String,
    },
    #[serde(rename = "auth_api_key_list")]
    AuthApiKeyList {
        request_id: u64,
        keys: Vec<ApiKeySummary>,
    },
    #[serde(rename = "auth_api_key_revoked")]
    AuthApiKeyRevoked { request_id: u64, key_id: String },
    #[serde(rename = "auth_status")]
    AuthStatus {
        request_id: u64,
        local_trust_enabled: bool,
        pekohub_jwt_enabled: bool,
        api_key_enabled: bool,
        api_key_count: usize,
    },

    // ── Principal operations ─────────────────────────────────────────
    /// Non-streaming result of `PrincipalSend`. Single packet with the
    /// root agent's final answer.
    #[serde(rename = "principal_sent")]
    PrincipalSent { request_id: u64, content: String },

    /// Streaming chunk of a `PrincipalSendStream` response. The daemon
    /// emits zero or more of these as the root agent agent produces
    /// assistant text. The frontend appends each `delta` to the
    /// in-flight assistant message.
    #[serde(rename = "principal_sent_chunk")]
    PrincipalSentChunk { request_id: u64, delta: String },

    /// Content-free agentic-iteration boundary marker for a
    /// `PrincipalSendStream` response. Emitted once at the start of each
    /// agentic loop iteration (when the runtime observes a
    /// `Lifecycle{Running}` event). Clients use it to break assistant
    /// text into one bubble per iteration and to show a "working"
    /// indicator while awaiting the next iteration's first token
    /// (e.g. during a tool call between iterations). `iteration` is
    /// 1-based. Tool-call / thinking detail is intentionally NOT sent —
    /// it stays backend-only in the session log.
    #[serde(rename = "principal_sent_iteration")]
    PrincipalSentIteration { request_id: u64, iteration: u32 },

    /// Final packet of a `PrincipalSendStream` response. Carries the
    /// full final answer (same content the non-streaming `PrincipalSent`
    /// would have returned) so the frontend can confirm the response
    /// and persist it. Always followed by a `Done` packet. `options`
    /// are the suggested replies posted with the answer (ADR-093) and
    /// `ask` the questions it asks (ADR-114), each omitted when none.
    #[serde(rename = "principal_sent_done")]
    PrincipalSentDone {
        request_id: u64,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ask: Option<peko_protocol::channel::Ask>,
    },

    /// Run-summary packet emitted by the daemon at the end of a
    /// principal-send run. Aggregates the run's tool-call errors and
    /// cumulative token usage so thin consumers that don't persist the
    /// session JSONL can surface
    /// these facts to the user.
    ///
    /// Always emitted between `PrincipalSent*` / `PrincipalSentDone` /
    /// `PrincipalSent` and the final `Done` packet on both Streaming
    /// and OneShot response kinds. Consumers that don't know about
    /// this variant should treat it as opaque (their `_ => {}`
    /// fallthrough already swallows it). All fields are
    /// `#[serde(default)]` so old CLIs tolerate a daemon that emits
    /// them and old daemons don't crash when deserializing CLI
    /// commands that include them in the future.
    ///
    /// `iterations` is the count of `Lifecycle{Running}` events
    /// observed by the daemon — i.e. the number of agentic-loop turns
    /// the LLM ran. `usage` is the cumulative token usage across all
    /// turns (peko-engine emits one `AgenticEvent::Usage` per run,
    /// immediately before `Lifecycle{End}`). `tool_errors` records
    /// every `ToolEnd { success: false }` event seen during the run,
    /// correlated against the most recent `ToolStart` for the same
    /// `tool_id` so the user sees `"<tool_name>: <error_msg>"`.
    #[serde(rename = "run_summary")]
    RunSummary {
        request_id: u64,
        #[serde(default)]
        iterations: u32,
        #[serde(default)]
        usage: Option<RunUsageSummary>,
        #[serde(default)]
        tool_errors: Vec<ToolErrorEntry>,
    },

    /// A tool call started in a streaming send's run. `input` is a
    /// short redacted summary of the arguments, sent only when the
    /// caller is the peko's owner (results and arguments can carry the
    /// owner's private context).
    #[serde(rename = "principal_sent_tool_start")]
    PrincipalSentToolStart {
        request_id: u64,
        tool_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
    },

    /// A tool call finished. `output` is a short redacted excerpt of
    /// the result, owner only, like `input`.
    #[serde(rename = "principal_sent_tool_end")]
    PrincipalSentToolEnd {
        request_id: u64,
        tool_id: String,
        name: String,
        success: bool,
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },

    /// A thinking (reasoning) text delta. Owner only: thinking can
    /// quote the prompt's private sections.
    #[serde(rename = "principal_sent_thinking")]
    PrincipalSentThinking { request_id: u64, delta: String },

    /// Successor packet emitted when a steering message was queued
    /// during the final-iteration drain of `PrincipalSendStream` and
    /// the predecessor's run has now completed. The runtime drained
    /// the pending steering, started a fresh run for it, and is now
    /// delivering the answer. `predecessor_request_id` is the
    /// original `request_id` of the streamed send; `request_id` is the
    /// fresh id of the successor run (returned so the client can
    /// correlate if it wants to steer the new run). Multiple
    /// `PrincipalSentSuccessor` packets may follow the predecessor's
    /// `PrincipalSentDone`; each carries the full content of one
    /// drained steering item. The original `Done { request_id:
    /// predecessor_request_id, success: true }` closes the original
    /// stream after the successors have been delivered.
    #[serde(rename = "principal_sent_successor")]
    PrincipalSentSuccessor {
        predecessor_request_id: u64,
        request_id: u64,
        content: String,
    },

    /// Response to a `PrincipalLog` request. Returns one bounded page of
    /// the peer's DM-channel conversation for `(principal_did, peer)` —
    /// `messages` ordered oldest-to-newest, `next_cursor` opaque
    /// for paging older pages, and `has_more` true when more pages
    /// exist. Pre-launch clean cutover: no `session_id`, no
    /// `HistoryEvent`s, no session-internal vocabulary. Errors emit
    /// `Error { code, message }` with `code` in
    /// `"not_found" | "forbidden" | "bad_cursor" | "internal_error"`.
    #[serde(rename = "principal_log")]
    PrincipalLog {
        request_id: u64,
        name: String,
        peer: peko_auth::ActorRef,
        messages: Vec<PrincipalLogMessage>,
        next_cursor: Option<String>,
        has_more: bool,
        /// The conversation's last run failed (ADR-089 D5): shown beside
        /// it, never written into it. Absent once a run succeeds, after a
        /// restart, and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_failure: Option<RunFailureInfo>,
        /// ADR-126: the DM channel this thread is, for a client that
        /// reacts on it (`channel_post` `react`). Absent from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<peko_protocol::channel::ChannelId>,
    },

    /// A peko's first turn so far (ADR-104 D4).
    #[serde(rename = "principal_setup_status")]
    PrincipalSetupStatus {
        request_id: u64,
        name: String,
        /// `provisioned` | `defined` | `genesis_pending` | `organized`.
        /// Anything but `organized` means the first turn is not over.
        boot_state: String,
        /// Whether a turn is running in the main session right now, so
        /// `principal_stop` with `main` has something to stop.
        running: bool,
        /// The setup steps its definition lists (`[intent] setup`).
        setup: Vec<String>,
        /// Its most recent tool calls, oldest first, at most 30.
        steps: Vec<SetupStepInfo>,
        /// The peko's own report (`kb/setup.md`), once it wrote one;
        /// at most 16 KiB.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<String>,
        /// Where setup stands (ADR-106): `none` (no steps listed),
        /// `pending` (some steps not reported, nothing scheduled),
        /// `running` (a setup turn is scheduled or running), `done`
        /// (every step reported).
        #[serde(default)]
        setup_state: String,
        /// Each setup step with its result, in order, read from the
        /// report.
        #[serde(default)]
        results: Vec<SetupResultInfo>,
        /// Why its first turn last failed, while that turn is not over
        /// (it is tried again at the next boot, when its model changes,
        /// or on `principal_setup_run`). Absent from older engines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_turn_error: Option<String>,
        /// The bootstrap commands its seed declared (issue #818), in
        /// order, with how each stands. They run before the first turn's
        /// model is checked or called; a `failed` one stopped everything
        /// after it. Empty for a peko with none, and from older engines.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bootstrap: Vec<BootstrapStepInfo>,
        /// What follows the bootstrap commands: `continue` (the first
        /// turn, on a model) or `finish` (nothing: no model is called).
        /// Absent without bootstrap commands.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bootstrap_then: Option<String>,
        /// The model its turns need and this computer doesn't have: the
        /// id it is set to that isn't in the model list (or is turned
        /// off), or `""` when it is set to none. Absent when its model is
        /// there, and from older engines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        missing_model: Option<String>,
    },

    /// The approval requests waiting for the owner, oldest first.
    #[serde(rename = "approval_list")]
    ApprovalList {
        request_id: u64,
        name: String,
        approvals: Vec<ApprovalInfo>,
    },

    /// What the owner's decision did (`message`: e.g. "Approved apr_…
    /// Running it for … now").
    #[serde(rename = "approval_decided")]
    ApprovalDecided {
        request_id: u64,
        id: String,
        approved: bool,
        message: String,
    },

    /// A peko's secret names and waiting requests (ADR-116).
    #[serde(rename = "secret_list_result")]
    SecretList {
        request_id: u64,
        name: String,
        secrets: Vec<String>,
        waiting: Vec<SecretRequestInfo>,
    },

    /// A peko's recent turns that changed files (ADR-117).
    #[serde(rename = "turn_changes_result")]
    TurnChanges {
        request_id: u64,
        name: String,
        turns: Vec<crate::tools::changes::TurnSummary>,
    },

    /// What undoing a turn did: files put back, and files left alone.
    #[serde(rename = "turn_undone")]
    TurnUndone {
        request_id: u64,
        turn: String,
        restored: Vec<String>,
        skipped: Vec<UndoSkipped>,
    },

    /// The answer to a `browser` request (ADR-119). A `frame` names the
    /// picture as a file on this computer (`path`), not as data: a
    /// picture does not fit in one packet.
    #[serde(rename = "browser_result")]
    BrowserResult {
        request_id: u64,
        body: serde_json::Value,
    },

    /// The answer to `computer_state`, `computer_resume`, `computer_stop`
    /// and `computer_setup` (ADR-123): `using` (the peko, its session and
    /// its latest action, while it used the screen in the last 30
    /// seconds), `paused`, `available`, `permissions`, and for a stop or
    /// setup what it did.
    #[serde(rename = "computer_result")]
    ComputerResult {
        request_id: u64,
        body: serde_json::Value,
    },

    /// What `secret_provide` / `secret_decline` / `secret_delete` did.
    #[serde(rename = "secret_done")]
    SecretDone { request_id: u64, message: String },

    /// One message on a `PrincipalLogWatch` stream — a replayed or
    /// freshly posted row of the peer's DM channel, in the same shape
    /// `PrincipalLog` pages carry. Heartbeats ride the same stream as
    /// `Heartbeat` packets; the stream has no terminal `Done`.
    #[serde(rename = "principal_log_appended")]
    PrincipalLogAppended {
        request_id: u64,
        message: PrincipalLogMessage,
    },

    /// A peko's visitor rules (`principal_access_get` / `_set`).
    /// `problem` says why its `ACCESS.toml` is refused; the lists are
    /// then empty and the file must be fixed by hand.
    #[serde(rename = "principal_access")]
    PrincipalAccess {
        request_id: u64,
        name: String,
        visitors: crate::security::access::Shared,
        people: Vec<AccessPerson>,
        /// The people and pekos it has had one-to-one conversations
        /// with, other than its owner: who could be given a section.
        known: Vec<AccessKnown>,
        /// The people `people` does not say everything about. Setting
        /// `people` leaves those rules as they are.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unshown: Vec<AccessUnshown>,
        /// The MCP servers in its workspace, by id.
        servers: Vec<String>,
        /// The peko's workspace, absolute on this computer: the paths in
        /// the rules are relative to it.
        workspace: String,
        /// Names what everyone, and each person with a rule about them,
        /// reaches as of this answer, for `principal_access_set` to say
        /// which rules it changes. Opaque. Absent
        /// with a `problem`, and from older runtimes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        problem: Option<String>,
    },
    /// One post on a `PrincipalSentWatch` stream: what the peko said,
    /// to whom (`to`, the other member of the conversation), and in
    /// which channel. `message.id` is the post's stable id when it has
    /// one, so a relay can skip a post it already delivered.
    #[serde(rename = "principal_sent_appended")]
    PrincipalSentAppended {
        request_id: u64,
        to: peko_auth::ActorRef,
        channel: String,
        message: PrincipalLogMessage,
    },

    #[serde(rename = "principal_exported")]
    PrincipalExported {
        request_id: u64,
        name: String,
        output_path: String,
    },

    #[serde(rename = "principal_imported")]
    PrincipalImported {
        request_id: u64,
        name: String,
        config_path: String,
        /// What became of the peko's place on PekoHub, when it had one:
        /// registered from this computer, or what the owner must do.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },

    /// Result of previewing a `.peko` package before import.
    #[serde(rename = "principal_import_previewed")]
    PrincipalImportPreviewed {
        request_id: u64,
        name: String,
        version: String,
        did: String,
        description: Option<String>,
        agents: Vec<String>,
        inventory: crate::registry::packaging::ExecutableInventory,
        manifest_checksum: String,
        validation_errors: Vec<String>,
        validation_warnings: Vec<String>,
    },

    #[serde(rename = "principal_permission_granted")]
    PrincipalPermissionGranted {
        request_id: u64,
        name: String,
        subject: peko_auth::ActorRef,
        permission: peko_auth::ownership::Permission,
    },

    #[serde(rename = "principal_owner_transferred")]
    PrincipalOwnerTransferred {
        request_id: u64,
        name: String,
        owner: peko_auth::ActorRef,
    },

    /// An online principal's transfer became an offer (ADR-081 D4,
    /// amended): it moves when the new owner accepts on PekoHub, and until
    /// then the owner is unchanged. `message` is PekoHub's, ready to show.
    #[serde(rename = "principal_transfer_offered")]
    PrincipalTransferOffered {
        request_id: u64,
        name: String,
        message: String,
    },

    #[serde(rename = "principal_permission_revoked")]
    PrincipalPermissionRevoked {
        request_id: u64,
        name: String,
        subject: peko_auth::ActorRef,
        permission: peko_auth::ownership::Permission,
    },

    #[serde(rename = "principal_permissions")]
    PrincipalPermissions {
        request_id: u64,
        permissions: Vec<peko_auth::ownership::PermissionGrant>,
    },

    /// Result of `PrincipalSetStatus`. Echoes the persisted status so
    /// callers can confirm the daemon applied the change.
    #[serde(rename = "principal_status_updated")]
    PrincipalStatusUpdated {
        request_id: u64,
        name: String,
        status: String,
    },

    /// Result of `PrincipalRegister`. Echoes the persisted exposure.
    #[serde(rename = "principal_registration_updated")]
    PrincipalRegistrationUpdated {
        request_id: u64,
        name: String,
        local_id: String,
        hub_id: Option<String>,
        exposure: String,
    },

    /// PR #11: result of `PrincipalMintInvite`. Returns the wire
    /// token (claims + signature), the structured claims, and the
    /// share URL the caller can hand to the recipient. The CLI
    /// prints just the URL; the desktop renders it as a copy-paste
    /// box plus a Burn button.
    #[serde(rename = "principal_invite_minted")]
    PrincipalInviteMinted {
        request_id: u64,
        name: String,
        token: String,
        url: String,
        claims: crate::tunnel::InviteClaims,
    },

    /// PR #11: result of `PrincipalRevokeInvite`. Confirms the
    /// `jti` was added to the kept revocation set; the next
    /// inbound request presenting that token will be rejected.
    #[serde(rename = "principal_invite_revoked")]
    PrincipalInviteRevoked {
        request_id: u64,
        name: String,
        jti: String,
    },
    // (Session-inbox steering variants — MessageQueued, PendingMessages,
    // MessageCancelled, SteeringMessageSummary — were retired under
    // ADR-042. External steering of an in-flight session is no longer
    // reachable from the IPC surface; if a future ADR reintroduces it,
    // it must key off PrincipalMemory rather than legacy
    // SessionService.)
}

/// Summary of an extension for IPC responses
/// Catalog-summary view of one configured model entry.
///
/// This is the canonical list-row shape for the model-first catalog
/// (`models.toml`). The wire field for the API format stays the short
/// form (`"openai"` / `"anthropic"`) so the desktop's existing
/// rendering code keeps working without a coord change; the runtime
/// translates to/from the catalog's `ApiFormat`
/// (`openai_completions` / `anthropic_messages`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelSummary {
    pub id: String,
    pub display_name: String,
    /// Template/preset id this entry was seeded from. `None` for
    /// fully custom entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    /// Short wire id: `"openai"` or `"anthropic"`. The desktop's
    /// existing renderer reads this field, so the on-wire value stays
    /// stable; the runtime translates to/from the catalog's
    /// `ApiFormat` (`openai_completions` / `anthropic_messages`).
    #[serde(rename = "api_format")]
    pub api_type: String,
    /// Base URL configured for this model. Empty for presets
    /// where the user must supply a deployment URL (e.g.
    /// `azure-openai`).
    pub base_url: String,
    /// Model id as it appears on the wire (e.g. `gpt-4o`,
    /// `claude-sonnet-4-5`).
    pub model_id: String,
    /// Maximum context length in tokens (input + output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Maximum output tokens for a single response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Optional extra HTTP headers (e.g. `OpenAI-Organization`).
    /// Empty for most entries; non-empty for vendors that require a
    /// tenant header.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Reference to a credential in the vault. `None` means the model
    /// does not require an API key (e.g. a local Ollama endpoint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    pub requires_key: bool,
    /// True iff the catalog entry has `requires_key = false` (local
    /// model like Ollama). Surfaced to the desktop so it can hide
    /// the "Add Key" CTA.
    pub is_local: bool,
    /// Catalog `enabled` flag. Disabled entries still appear in the
    /// list so the desktop can render them greyed-out / at the bottom
    /// of the models panel.
    pub enabled: bool,
    /// PR 1 / `feature/model-first-config`: declarative capability
    /// descriptor (vision, audio, tools, streaming, thinking,
    /// json_mode, pricing). `None` for entries written before
    /// PR 1; the desktop falls back to `ModelSpec::default()` in
    /// that case (text-only, no tools, no thinking, streaming on).
    /// Field is skipped from JSON when absent so old daemons and
    /// old desktop builds keep working against new packets, and
    /// vice versa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ModelSpec>,
    /// How hard the model thinks on every turn; absent sends no
    /// effort (the provider's own default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<peko_provider_api::ThinkingEffort>,
    /// The levels the model takes, as its provider listed them when it
    /// was added; empty when not known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<peko_provider_api::ThinkingEffort>,
    /// Phase 2 of `feature/multi-model-subagents`: free-text
    /// user note attached to this entry. Surfaced on the IPC
    /// `model.list` / `model.show` replies and (via the
    /// `ModelList` builtin) to the parent agent so it can pick
    /// models using both `spec` flags and subjective annotations.
    /// `None` for entries written before Phase 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// PR 1 / `feature/model-first-config`: IPC mirror of
/// `peko_providers::spec::ModelSpec`. Kept in this file (rather than
/// imported from `peko_providers`) so the wire shape is owned by the
/// IPC layer and can evolve independently. All fields use
/// `#[serde(default)]` so packets emitted by a pre-PR-1 daemon
/// deserialize cleanly into the new field set.
///
/// The mirror is intentionally one-way: the daemon reads `ModelSpec`
/// from `ModelConfig::spec` and projects it onto this struct. The
/// desktop never round-trips a `ModelSpec` back through IPC — edits
/// go through the catalog file (`peko model edit` / `peko model add`)
/// rather than the IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelSpec {
    #[serde(default)]
    pub image_input: bool,
    #[serde(default)]
    pub audio_input: bool,
    #[serde(default)]
    pub video_input: bool,
    #[serde(default)]
    pub tool_support: ModelToolSupport,
    #[serde(default = "default_streaming_true")]
    pub streaming: bool,
    #[serde(default)]
    pub thinking: ModelThinkingMode,
    #[serde(default)]
    pub json_mode: bool,
    /// ADR-061 (D4): judgment-class model flag. Read by the
    /// `ModelCall` built-in's judgment-mode gate; the desktop does
    /// not consume it today.
    #[serde(default)]
    pub decisions: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricingHint>,
}

fn default_streaming_true() -> bool {
    true
}

impl Default for ModelSpec {
    fn default() -> Self {
        Self {
            image_input: false,
            audio_input: false,
            video_input: false,
            tool_support: ModelToolSupport::None,
            streaming: true,
            thinking: ModelThinkingMode::Disabled,
            json_mode: false,
            decisions: false,
            pricing: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ModelToolSupport {
    None,
    FunctionCalling,
    Full,
}

impl Default for ModelToolSupport {
    fn default() -> Self {
        ModelToolSupport::None
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ModelThinkingMode {
    Disabled,
    Optional,
    Required,
    CustomBudget,
}

impl Default for ModelThinkingMode {
    fn default() -> Self {
        ModelThinkingMode::Disabled
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelPricingHint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_per_million: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_per_million: Option<f64>,
    /// USD per 1M cached input tokens read; `None` = input rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million: Option<f64>,
    /// USD per 1M input tokens written to the cache; `None` = input rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million: Option<f64>,
}

/// Legacy preset wire row, retained for decoding older IPC responses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelTemplateInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

/// Legacy preset wire shape. ModelTemplates now returns an empty list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelPresetInfo {
    pub id: String,
    pub display_name: String,
    /// `"openai"` or `"anthropic"` — matches `ModelSummary::api_type`
    /// and the underlying `ApiFormat` enum's snake-case wire ids.
    pub api_type: String,
    /// Base URL. Empty string for presets where the user must
    /// supply a deployment URL (e.g. `azure-openai`).
    pub base_url: String,
    pub requires_key: bool,
    pub default_model: String,
    pub models: Vec<ModelTemplateInfo>,
}

/// One provider Peko names (`ProviderListResult`, ADR-132). It says
/// where the provider is and how it is paid for, never which models it
/// has or what they cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub base_url: String,
    /// `openai_completions`, `openai_responses`, or `anthropic_messages`.
    pub api_format: String,
    /// How it is paid for: `key`, `plan` (a sign-in the runtime has
    /// for this provider), `none` (a server on this computer).
    pub auth: Vec<String>,
    /// Where a person gets a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_url: Option<String>,
    /// Whether `model_balance` can ask this provider what is left.
    #[serde(default)]
    pub has_balance: bool,
    /// `bundled` (shipped with the runtime) or `models_dev` (a
    /// suggestion from the public catalog).
    pub source: String,
}

impl From<&peko_providers::provider_list::ListedProvider> for ProviderInfo {
    fn from(p: &peko_providers::provider_list::ListedProvider) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            base_url: p.base_url.clone(),
            api_format: p.api_format.as_str().to_string(),
            auth: p.auth.iter().map(|a| a.as_str().to_string()).collect(),
            key_url: p.key_url.clone(),
            has_balance: p.balance.is_some(),
            source: p.source.as_str().to_string(),
        }
    }
}

/// What a provider says is left on an account (`ModelBalanceResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelBalanceWire {
    pub remaining: f64,
    /// `USD`, `CNY`, … when the provider or its entry says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

/// The rate limits a model's last reply reported
/// (`ModelBalanceResult`). Providers report different ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelLimitsWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_remaining: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_remaining: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_limit: Option<u64>,
    /// When the request limit fills up again, RFC 3339, where the reply said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_reset_at: Option<String>,
    /// When the token limit fills up again, RFC 3339, where the reply said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_reset_at: Option<String>,
    /// When the reply arrived, RFC 3339.
    pub seen_at: String,
}

/// Arguments for `RequestPacket::ModelDiscover`: the endpoint, as for
/// `ModelAdd`, and the key to list with.
#[derive(Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelDiscoverArgs {
    pub base_url: String,
    /// `openai_completions`, `openai_responses`, or `anthropic_messages`.
    pub api_format: String,
    /// Not stored. Absent for keyless endpoints.
    #[serde(default)]
    pub key: Option<String>,
}

impl std::fmt::Debug for ModelDiscoverArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelDiscoverArgs")
            .field("base_url", &self.base_url)
            .field("api_format", &self.api_format)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// A group's home and PekoHub registration in a `ChannelInfoResult`
/// (ADR-092 D1/D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChannelGroupSummary {
    /// The group is managed on this computer: its settings, roster and
    /// invite links. For a group with a signed roster (ADR-150) that is
    /// any computer of its owner; a group without one is on
    /// its owner's computer only. The name is kept for clients.
    pub home_here: bool,
    /// The owner's address.
    pub owner: String,
    /// The group's PekoHub ID, once registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    /// Its page on the website, once registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// `invite_only`, once registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    /// The group has a signed roster (ADR-150 D2), so it can be renamed
    /// and handed over.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub signed: bool,
}

/// One member of a channel in a `ChannelInfoResult`, as people read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChannelPerson {
    /// Their canonical address (`principal:hub:<id>`, `user:hub:<id>`,
    /// `principal:local:<id>`, `user:local:local`).
    pub address: String,
    /// The other forms they appear as here: a remote peko's signing
    /// `did:key`, a person's Hub address, a local id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// `principal` (a peko) or `user` (a person).
    pub kind: String,
    /// Their name, when known: a peko's name, a person's PekoHub
    /// display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A person's PekoHub handle, when known (ADR-124): unique, where
    /// names may repeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// A peko's display name, when it has one (ADR-142 D7); its handle is
    /// `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// This runtime's own person.
    #[serde(default)]
    pub you: bool,
    /// Hosted on this runtime (a peko here, or you).
    #[serde(default)]
    pub here: bool,
}

/// One peko hosted on this runtime in a `ChannelInfoResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChannelPekoWake {
    pub name: String,
    pub local_id: String,
    pub wake: peko_channel::WakePolicy,
}

/// Where a ChatGPT sign-in stands (ADR-115).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlanSignInState {
    /// Waiting for the browser (or a pasted address).
    Waiting,
    /// Signed in and stored. `models` are the ones the plan offers
    /// (empty when the list could not be read); a model is added with
    /// `model_add`, `api_format` `openai_responses`, `base_url`
    /// `https://api.openai.com/v1` and this `credential_id`.
    Done {
        credential_id: String,
        account: String,
        models: Vec<PlanModelWire>,
    },
    /// The sign-in failed; `message` says why, for people.
    Failed { message: String },
    /// Cancelled, or no such sign-in (it ended long ago, or the engine
    /// restarted).
    Gone,
}

/// A model a ChatGPT plan offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlanModelWire {
    /// The wire model id.
    pub slug: String,
    pub display_name: String,
    /// What the plan's list says about the model.
    #[serde(default, skip_serializing_if = "ModelFactsWire::is_empty")]
    pub reported: ModelFactsWire,
    /// What models.dev suggests, when it knows the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<ModelFactsWire>,
}

/// A model an endpoint lists (`ModelsDiscovered`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DiscoveredModelWire {
    /// The wire model id.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// What the endpoint's own list says. Many lists say nothing but
    /// the id.
    #[serde(default, skip_serializing_if = "ModelFactsWire::is_empty")]
    pub reported: ModelFactsWire,
    /// What the public models.dev catalog says, fetched when asked:
    /// a suggestion for the person to accept or edit, never stored
    /// unasked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<ModelFactsWire>,
}

/// What is known about a model's limits and abilities. Every field is
/// optional: absent is "not said", not "no".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelFactsWire {
    /// Tokens the model takes in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_input: Option<bool>,
    /// Function calling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ModelThinkingFactsWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricingHint>,
}

impl ModelFactsWire {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// How a model thinks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelThinkingFactsWire {
    pub supported: bool,
    /// `true`: thinking cannot be turned off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// Effort levels the model takes, lowercase, as the source names
    /// them (`low`, `medium`, `high`, `xhigh`, `max`, `none`, …). Empty
    /// when thinking is only on or off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

impl From<peko_providers::discovery::ModelFacts> for ModelFactsWire {
    fn from(f: peko_providers::discovery::ModelFacts) -> Self {
        Self {
            context_window: f.context_window,
            max_output_tokens: f.max_output_tokens,
            image_input: f.image_input,
            audio_input: f.audio_input,
            video_input: f.video_input,
            tools: f.tools,
            thinking: f.thinking.map(|t| ModelThinkingFactsWire {
                supported: t.supported,
                required: t.required,
                efforts: t.efforts,
                default_effort: t.default_effort,
            }),
            pricing: f.pricing.map(|p| ModelPricingHint {
                input_per_million: p.input_per_million,
                output_per_million: p.output_per_million,
                cache_read_per_million: p.cache_read_per_million,
                cache_write_per_million: p.cache_write_per_million,
            }),
        }
    }
}

impl From<peko_providers::discovery::DiscoveredModel> for DiscoveredModelWire {
    fn from(m: peko_providers::discovery::DiscoveredModel) -> Self {
        Self {
            id: m.id,
            display_name: m.display_name,
            reported: m.reported.into(),
            suggested: m.suggested.map(Into::into),
        }
    }
}

/// Explicit model endpoint settings, matching `peko model add`.
/// Credentials are stored in the vault; optional metadata is user authored.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelAddArgs {
    /// Retired preset selector; present requests receive migration guidance.
    #[serde(default)]
    pub template: Option<String>,
    /// Configured id. Defaults to the wire model id.
    #[serde(default)]
    pub name: Option<String>,
    /// Override the catalog display name.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Legacy compatibility flag, accepted without effect.
    #[serde(default)]
    pub custom: bool,
    /// API format: openai_completions, openai_responses, or anthropic_messages. Maps to
    /// `ApiFormat::from_wire`.
    #[serde(default)]
    pub api_format: Option<String>,
    /// Base URL for a custom model.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Whether the custom model requires an API key.
    /// Defaults to `true` when omitted.
    #[serde(default)]
    pub requires_key: Option<bool>,
    /// Exactly one wire model id. The vector shape is retained for IPC compatibility.
    #[serde(default)]
    pub model: Vec<String>,
    /// Store an API key in the vault immediately. Equivalent to
    /// `peko credential set <id>` after the add. Rejected for keyless entries.
    #[serde(default)]
    pub key: Option<String>,
    /// Reference an existing vault credential by id instead of
    /// storing a new key. Mutually exclusive with `key`.
    #[serde(default)]
    pub credential_id: Option<String>,
    /// Optional user-supplied limits and metadata; no vendor defaults.
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub spec: Option<ModelSpec>,
    #[serde(default)]
    pub compat: Option<peko_provider_api::ProviderCompat>,
    /// How hard the model thinks on every turn (`low` … `max`);
    /// absent or `none` sends no effort.
    #[serde(default)]
    pub effort: Option<peko_provider_api::ThinkingEffort>,
    /// The levels the model takes, as its endpoint (or models.dev)
    /// listed them, kept for changing the effort later.
    #[serde(default)]
    pub effort_levels: Vec<peko_provider_api::ThinkingEffort>,
    #[serde(default)]
    pub note: Option<String>,
}

/// Arguments for `RequestPacket::ModelUpdate`.
///
/// Every field except `id` is optional. Omitted fields leave the
/// existing catalog entry untouched; supplied fields replace the
/// current value. The daemon rewrites `models.toml` atomically.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelUpdateArgs {
    /// Catalog id of the entry to edit.
    pub id: String,
    /// Replace the display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Replace the API format. One of `"openai_completions"` |
    /// `"anthropic_messages"`; maps through `ApiFormat::from_wire`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_format: Option<String>,
    /// Replace the base URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Replace the wire model id (e.g. `gpt-4o`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Replace the context-window size (tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Replace the max output tokens for a single response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Replace the extra HTTP headers map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    /// Replace the credential reference (vault credential id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    /// Replace the `requires_key` flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_key: Option<bool>,
    /// Replace the `enabled` flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Replace the capability descriptor (which inputs the model takes,
    /// tools, thinking, ...). ADR-088: the desktop sets image / audio /
    /// video input here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ModelSpec>,
    /// Replace the effort; `none` clears it (the provider's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<peko_provider_api::ThinkingEffort>,
    /// Replace the levels the model takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_levels: Option<Vec<peko_provider_api::ThinkingEffort>>,
}

/// Structured outcome of a live model ping. Mirrors
/// `providers::validator::CredentialTestOutcome` in an owned,
/// serializable shape suitable for the `ModelTested` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelTestResult {
    pub ok: bool,
    pub message: String,
    pub latency_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_used: Option<String>,
}

/// One row of `CredentialsListed`. Redacted — never carries the
/// secret material. The full record (including metadata) is fetched
/// via `CredentialGet`; the material itself is only available via
/// `CredentialGetMaterial` (RP3A: audit-logged).
///
/// `id` is the credential's UUID. `namespace` and `name` together
/// identify the slot (`provider:openai / default`,
/// `mcp:analytics / default`, `oauth:myremote / default`, …).
/// `kind` is the lowercase snake_case spelling of
/// [`crate::common::vault::CredentialKind`] (`api_key`,
/// `bearer_token`, `oauth_token`, `basic_auth`, `private_key`,
/// `generic_secret`).
///
/// `last_tested_at` is an ISO-8601 UTC stamp from the most recent
/// `CredentialTest` against this credential; `last_tested_ok`
/// records the outcome. Both are `None` until the first test runs.
///
/// `is_referenced` / `referenced_by` (PR 3 / `feature/model-first-config`):
/// populated when the catalog has at least one `ModelConfig` whose
/// `credential_id` matches this row. `is_referenced` is the cheap
/// summary flag the desktop paints next to the credential name;
/// `referenced_by` carries the dependent `ModelSummary` rows so the
/// delete confirmation dialog can show jump links without a follow-up
/// `model list` round-trip. `#[serde(default)]` keeps the field
/// forward+backward compatible — old daemons that don't compute
/// references deserialize as `false` / `[]`, and old clients ignore
/// the fields on a new daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CredentialRow {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub kind: String,
    pub has_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_tested_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_tested_ok: Option<bool>,
    #[serde(default)]
    pub system_owned: bool,
    #[serde(default)]
    pub is_referenced: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referenced_by: Vec<ModelSummary>,
}

/// Full credential record returned by `CredentialGet`. Includes
/// metadata but NOT the secret material — use
/// [`ResponsePacket::CredentialMaterial`] for that.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Credential {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub kind: String,
    #[serde(default = "serde_json::Value::default")]
    pub metadata: serde_json::Value,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_tested_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_tested_ok: Option<bool>,
    #[serde(default)]
    pub system_owned: bool,
}

/// Rotation binding wire shape. Carries the slot key (the map key
/// itself), strategy name, and ordered list of credential ids.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RotationBindingWire {
    pub key: String,
    pub strategy: String,
    pub order: Vec<String>,
}

/// A single doctor check result
/// Runtime metadata response for IPC (ADR-032)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RuntimeMetadataResponse {
    pub runtime_id: String,
    pub display_name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub version: String,
    pub capabilities: Vec<String>,
    pub host_info: HostInfoResponse,
}

/// Host information response for IPC (ADR-032)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HostInfoResponse {
    pub os: String,
    pub arch: String,
    pub hostname: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub message: String,
    pub suggestion: Option<String>,
}

/// API key summary for IPC responses (ADR-034)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ApiKeySummary {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub scopes: Vec<String>,
    pub enabled: bool,
}

impl AuthenticatedRequest {
    /// Deserialize an authenticated request from JSON bytes.
    ///
    /// First tries to parse as `AuthenticatedRequest` (with auth envelope).
    /// If that fails, falls back to plain `RequestPacket` with `AuthCredential::None`.
    ///
    /// # Errors
    /// Returns error if deserialization fails for both formats.
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        // Try the new format first
        if let Ok(envelope) = serde_json::from_slice::<Self>(bytes) {
            return Ok(envelope);
        }
        // Fall back to plain RequestPacket (old clients)
        let packet = serde_json::from_slice::<RequestPacket>(bytes)?;
        Ok(Self {
            auth: AuthHeader::default(),
            packet,
        })
    }

    /// Get the request ID from the inner packet
    #[must_use]
    pub fn request_id(&self) -> u64 {
        self.packet.request_id()
    }

    /// Serialize to JSON bytes
    ///
    /// # Errors
    /// Returns error if serialization fails
    pub fn to_bytes(&self) -> anyhow::Result<Vec<u8>> {
        let json = serde_json::to_vec(self)?;
        if json.len() > MAX_PACKET_SIZE {
            anyhow::bail!(
                "Packet size {} exceeds maximum {}",
                json.len(),
                MAX_PACKET_SIZE
            );
        }
        Ok(json)
    }
}

impl ResponsePacket {
    /// Get the request ID from any variant
    #[must_use]
    pub fn request_id(&self) -> u64 {
        match self {
            Self::Text { request_id, .. }
            | Self::ToolExecuted { request_id, .. }
            | Self::Done { request_id, .. }
            | Self::Error { request_id, .. }
            | Self::Pong { request_id, .. }
            | Self::Heartbeat { request_id }
            | Self::ShuttingDown { request_id }
            | Self::AuditEvents { request_id, .. }
            | Self::PrincipalList { request_id, .. }
            | Self::PrincipalGet { request_id, .. }
            | Self::PrincipalCreated { request_id, .. }
            | Self::PrincipalUpdated { request_id, .. }
            | Self::PrincipalRenamed { request_id, .. }
            | Self::PrincipalRemoved { request_id, .. }
            | Self::AvatarPicture { request_id, .. }
            | Self::PrincipalLoaded { request_id, .. }
            | Self::SystemStatus { request_id, .. }
            | Self::SystemDoctor { request_id, .. }
            | Self::ModelList { request_id, .. }
            | Self::ModelReloaded { request_id, .. }
            | Self::ModelTemplates { request_id, .. }
            | Self::ModelsDiscovered { request_id, .. }
            | Self::ProviderListResult { request_id, .. }
            | Self::ModelBalanceResult { request_id, .. }
            | Self::ModelAdded { request_id, .. }
            | Self::ModelUpdated { request_id, .. }
            | Self::ModelRemoved { request_id, .. }
            | Self::ModelTested { request_id, .. }
            | Self::CredentialsListed { request_id, .. }
            | Self::CredentialSetDone { request_id, .. }
            | Self::CredentialDeleted { request_id, .. }
            | Self::ChatgptSignInStarted { request_id, .. }
            | Self::ChatgptSignInState { request_id, .. }
            | Self::CredentialGot { request_id, .. }
            | Self::CredentialMaterial { request_id, .. }
            | Self::BindingsListed { request_id, .. }
            | Self::BindingSetDone { request_id, .. }
            | Self::BindingDeleted { request_id, .. }
            | Self::SystemCleaned { request_id, .. }
            | Self::RuntimeId { request_id, .. }
            | Self::RuntimeInfo { request_id, .. }
            | Self::AuthApiKeyCreated { request_id, .. }
            | Self::AuthApiKeyList { request_id, .. }
            | Self::AuthApiKeyRevoked { request_id, .. }
            | Self::AuthStatus { request_id, .. }
            | Self::PrincipalSent { request_id, .. }
            | Self::PrincipalSentChunk { request_id, .. }
            | Self::PrincipalSentIteration { request_id, .. }
            | Self::PrincipalSentDone { request_id, .. }
            | Self::PrincipalSentSuccessor { request_id, .. }
            | Self::PrincipalSentToolStart { request_id, .. }
            | Self::PrincipalSentToolEnd { request_id, .. }
            | Self::PrincipalSentThinking { request_id, .. }
            | Self::RunSummary { request_id, .. }
            | Self::PrincipalLog { request_id, .. }
            | Self::PrincipalLogAppended { request_id, .. }
            | Self::PrincipalAccess { request_id, .. }
            | Self::PrincipalSentAppended { request_id, .. }
            | Self::ApprovalList { request_id, .. }
            | Self::PrincipalSetupStatus { request_id, .. }
            | Self::ApprovalDecided { request_id, .. }
            | Self::SecretList { request_id, .. }
            | Self::SecretDone { request_id, .. }
            | Self::BrowserResult { request_id, .. }
            | Self::ComputerResult { request_id, .. }
            | Self::TurnChanges { request_id, .. }
            | Self::TurnUndone { request_id, .. }
            | Self::PrincipalExported { request_id, .. }
            | Self::PrincipalImported { request_id, .. }
            | Self::PrincipalImportPreviewed { request_id, .. }
            | Self::PrincipalPermissionGranted { request_id, .. }
            | Self::PrincipalPermissionRevoked { request_id, .. }
            | Self::PrincipalOwnerTransferred { request_id, .. }
            | Self::PrincipalTransferOffered { request_id, .. }
            | Self::PrincipalPermissions { request_id, .. }
            | Self::PrincipalStatusUpdated { request_id, .. }
            | Self::PrincipalRegistrationUpdated { request_id, .. }
            | Self::TunnelStatus { request_id, .. }
            | Self::RuntimeRegistered { request_id, .. }
            | Self::AccountSignInState { request_id, .. }
            | Self::ComputerRemoved { request_id, .. }
            | Self::PageResult { request_id, .. }
            | Self::SeedPublished { request_id, .. }
            | Self::Status { request_id, .. }
            | Self::QuotaStatus { request_id, .. }
            | Self::UsageReportResult { request_id, .. }
            | Self::PrincipalInviteMinted { request_id, .. }
            | Self::PrincipalInviteRevoked { request_id, .. }
            | Self::ChannelCreated { request_id, .. }
            | Self::ChannelInvited { request_id, .. }
            | Self::ChannelPosted { request_id, .. }
            | Self::ScheduledSaved { request_id, .. }
            | Self::ScheduledListResult { request_id, .. }
            | Self::ChannelPeekResult { request_id, .. }
            | Self::ChannelEventReceived { request_id, .. }
            | Self::ChannelMembersResult { request_id, .. }
            | Self::ChannelListResult { request_id, .. }
            | Self::ChannelLeft { request_id, .. }
            | Self::ChannelMemberLeft { request_id, .. }
            | Self::ChannelPinnedToShared { request_id, .. }
            | Self::ChannelInfoResult { request_id, .. }
            | Self::ChannelRemoteDmOpened { request_id, .. }
            | Self::ChannelPersonDmOpened { request_id, .. }
            | Self::ChannelDmRequestsResult { request_id, .. }
            | Self::ChannelPersonDmsResult { request_id, .. }
            | Self::ChannelPekoDmsResult { request_id, .. }
            | Self::ChannelBlockedPeople { request_id, .. }
            | Self::ChannelHistoryPage { request_id, .. }
            | Self::ChannelPekoModelsResult { request_id, .. }
            | Self::ChannelPekoApprovalsResult { request_id, .. }
            | Self::ChannelInvitationsResult { request_id, .. }
            | Self::ChannelPersonGroupsResult { request_id, .. }
            | Self::ChannelGroupJoined { request_id, .. }
            | Self::ChannelGroupRegistered { request_id, .. }
            | Self::ChannelGroupLinkResult { request_id, .. }
            | Self::AccessShown { request_id, .. }
            | Self::AccessSetResult { request_id, .. }
            | Self::ChannelWakeSet { request_id, .. }
            | Self::ChannelWakesResult { request_id, .. }
            | Self::VisitorBlocksResult { request_id, .. }
            | Self::ChannelBoardResult { request_id, .. }
            | Self::ChannelUndeliveredResult { request_id, .. }
            | Self::DeviceCodeShown { request_id, .. }
            | Self::DeviceJoinRequestsResult { request_id, .. }
            | Self::DeviceJoinAnswered { request_id, .. }
            | Self::RecoveryKeyMade { request_id, .. }
            | Self::DeviceListResult { request_id, .. }
            | Self::CommunityHostingResult { request_id, .. }
            | Self::NetworkStatusResult { request_id, .. }
            | Self::LendingResult { request_id, .. }
            | Self::IdentityCodeResult { request_id, .. }
            | Self::ChannelReadMarked { request_id, .. }
            | Self::ChannelReadStateResult { request_id, .. }
            | Self::ChannelActivityResult { request_id, .. }
            | Self::ChannelTypingResult { request_id, .. }
            | Self::TypingSettingsResult { request_id, .. }
            | Self::ChannelAnnotationsResult { request_id, .. }
            | Self::ChannelAnnotated { request_id, .. }
            | Self::ChannelSitInResult { request_id, .. } => *request_id,
        }
    }

    /// Get the variant name without payload data.
    #[must_use]
    pub fn variant_name(&self) -> &'static str {
        match self {
            Self::Text { .. } => "Text",
            Self::ToolExecuted { .. } => "ToolExecuted",
            Self::Done { .. } => "Done",
            Self::Error { .. } => "Error",
            Self::Pong { .. } => "Pong",
            Self::Heartbeat { .. } => "Heartbeat",
            Self::ShuttingDown { .. } => "ShuttingDown",
            Self::AuditEvents { .. } => "AuditEvents",
            Self::PrincipalList { .. } => "PrincipalList",
            Self::PrincipalGet { .. } => "PrincipalGet",
            Self::PrincipalCreated { .. } => "PrincipalCreated",
            Self::PrincipalUpdated { .. } => "PrincipalUpdated",
            Self::PrincipalRenamed { .. } => "PrincipalRenamed",
            Self::PrincipalRemoved { .. } => "PrincipalRemoved",
            Self::AvatarPicture { .. } => "AvatarPicture",
            Self::PrincipalLoaded { .. } => "PrincipalLoaded",
            Self::SystemStatus { .. } => "SystemStatus",
            Self::SystemDoctor { .. } => "SystemDoctor",
            Self::ModelList { .. } => "ModelList",
            Self::ModelReloaded { .. } => "ModelReloaded",
            Self::ModelTemplates { .. } => "ModelTemplates",
            Self::ModelsDiscovered { .. } => "ModelsDiscovered",
            Self::ProviderListResult { .. } => "ProviderListResult",
            Self::ModelBalanceResult { .. } => "ModelBalanceResult",
            Self::ModelAdded { .. } => "ModelAdded",
            Self::ModelUpdated { .. } => "ModelUpdated",
            Self::ModelRemoved { .. } => "ModelRemoved",
            Self::ModelTested { .. } => "ModelTested",
            Self::CredentialsListed { .. } => "CredentialsListed",
            Self::CredentialSetDone { .. } => "CredentialSetDone",
            Self::CredentialDeleted { .. } => "CredentialDeleted",
            Self::ChatgptSignInStarted { .. } => "ChatgptSignInStarted",
            Self::ChatgptSignInState { .. } => "ChatgptSignInState",
            Self::CredentialGot { .. } => "CredentialGot",
            Self::CredentialMaterial { .. } => "CredentialMaterial",
            Self::BindingsListed { .. } => "BindingsListed",
            Self::BindingSetDone { .. } => "BindingSetDone",
            Self::BindingDeleted { .. } => "BindingDeleted",
            Self::SystemCleaned { .. } => "SystemCleaned",
            Self::RuntimeId { .. } => "RuntimeId",
            Self::RuntimeInfo { .. } => "RuntimeInfo",
            Self::AuthApiKeyCreated { .. } => "AuthApiKeyCreated",
            Self::AuthApiKeyList { .. } => "AuthApiKeyList",
            Self::AuthApiKeyRevoked { .. } => "AuthApiKeyRevoked",
            Self::AuthStatus { .. } => "AuthStatus",
            Self::PrincipalSent { .. } => "PrincipalSent",
            Self::PrincipalSentChunk { .. } => "PrincipalSentChunk",
            Self::PrincipalSentIteration { .. } => "PrincipalSentIteration",
            Self::PrincipalSentDone { .. } => "PrincipalSentDone",
            Self::PrincipalSentSuccessor { .. } => "PrincipalSentSuccessor",
            Self::PrincipalSentToolStart { .. } => "PrincipalSentToolStart",
            Self::PrincipalSentToolEnd { .. } => "PrincipalSentToolEnd",
            Self::PrincipalSentThinking { .. } => "PrincipalSentThinking",
            Self::RunSummary { .. } => "RunSummary",
            Self::PrincipalLog { .. } => "PrincipalLog",
            Self::PrincipalLogAppended { .. } => "PrincipalLogAppended",
            Self::PrincipalAccess { .. } => "PrincipalAccess",
            Self::PrincipalSentAppended { .. } => "PrincipalSentAppended",
            Self::ApprovalList { .. } => "ApprovalList",
            Self::PrincipalSetupStatus { .. } => "PrincipalSetupStatus",
            Self::ApprovalDecided { .. } => "ApprovalDecided",
            Self::SecretList { .. } => "SecretList",
            Self::SecretDone { .. } => "SecretDone",
            Self::BrowserResult { .. } => "BrowserResult",
            Self::ComputerResult { .. } => "ComputerResult",
            Self::TurnChanges { .. } => "TurnChanges",
            Self::TurnUndone { .. } => "TurnUndone",
            Self::PrincipalExported { .. } => "PrincipalExported",
            Self::PrincipalImported { .. } => "PrincipalImported",
            Self::PrincipalImportPreviewed { .. } => "PrincipalImportPreviewed",
            Self::PrincipalPermissionGranted { .. } => "PrincipalPermissionGranted",
            Self::PrincipalPermissionRevoked { .. } => "PrincipalPermissionRevoked",
            Self::PrincipalOwnerTransferred { .. } => "PrincipalOwnerTransferred",
            Self::PrincipalTransferOffered { .. } => "PrincipalTransferOffered",
            Self::PrincipalStatusUpdated { .. } => "PrincipalStatusUpdated",
            Self::PrincipalRegistrationUpdated { .. } => "PrincipalRegistrationUpdated",
            Self::PrincipalPermissions { .. } => "PrincipalPermissions",
            Self::TunnelStatus { .. } => "TunnelStatus",
            Self::RuntimeRegistered { .. } => "RuntimeRegistered",
            Self::AccountSignInState { .. } => "AccountSignInState",
            Self::ComputerRemoved { .. } => "ComputerRemoved",
            Self::PageResult { .. } => "PageResult",
            Self::SeedPublished { .. } => "SeedPublished",
            Self::Status { .. } => "Status",
            Self::QuotaStatus { .. } => "QuotaStatus",
            Self::UsageReportResult { .. } => "UsageReportResult",
            Self::PrincipalInviteMinted { .. } => "PrincipalInviteMinted",
            Self::PrincipalInviteRevoked { .. } => "PrincipalInviteRevoked",
            Self::ChannelCreated { .. } => "ChannelCreated",
            Self::ChannelInvited { .. } => "ChannelInvited",
            Self::ChannelPosted { .. } => "ChannelPosted",
            Self::ScheduledSaved { .. } => "ScheduledSaved",
            Self::ScheduledListResult { .. } => "ScheduledListResult",
            Self::ChannelPeekResult { .. } => "ChannelPeekResult",
            Self::ChannelEventReceived { .. } => "ChannelEventReceived",
            Self::ChannelMembersResult { .. } => "ChannelMembersResult",
            Self::ChannelListResult { .. } => "ChannelListResult",
            Self::ChannelLeft { .. } => "ChannelLeft",
            Self::ChannelMemberLeft { .. } => "ChannelMemberLeft",
            Self::ChannelPinnedToShared { .. } => "ChannelPinnedToShared",
            Self::ChannelInfoResult { .. } => "ChannelInfoResult",
            Self::ChannelRemoteDmOpened { .. } => "ChannelRemoteDmOpened",
            Self::ChannelPersonDmOpened { .. } => "ChannelPersonDmOpened",
            Self::ChannelDmRequestsResult { .. } => "ChannelDmRequestsResult",
            Self::ChannelPersonDmsResult { .. } => "ChannelPersonDmsResult",
            Self::ChannelPekoDmsResult { .. } => "ChannelPekoDmsResult",
            Self::ChannelBlockedPeople { .. } => "ChannelBlockedPeople",
            Self::ChannelHistoryPage { .. } => "ChannelHistoryPage",
            Self::ChannelPekoModelsResult { .. } => "ChannelPekoModelsResult",
            Self::ChannelPekoApprovalsResult { .. } => "ChannelPekoApprovalsResult",
            Self::ChannelInvitationsResult { .. } => "ChannelInvitationsResult",
            Self::ChannelPersonGroupsResult { .. } => "ChannelPersonGroupsResult",
            Self::ChannelGroupJoined { .. } => "ChannelGroupJoined",
            Self::ChannelGroupRegistered { .. } => "ChannelGroupRegistered",
            Self::ChannelGroupLinkResult { .. } => "ChannelGroupLinkResult",
            Self::AccessShown { .. } => "AccessShown",
            Self::AccessSetResult { .. } => "AccessSetResult",
            Self::ChannelWakeSet { .. } => "ChannelWakeSet",
            Self::ChannelWakesResult { .. } => "ChannelWakesResult",
            Self::VisitorBlocksResult { .. } => "VisitorBlocksResult",
            Self::ChannelBoardResult { .. } => "ChannelBoardResult",
            Self::ChannelUndeliveredResult { .. } => "ChannelUndeliveredResult",
            Self::DeviceCodeShown { .. } => "DeviceCodeShown",
            Self::DeviceJoinRequestsResult { .. } => "DeviceJoinRequestsResult",
            Self::DeviceJoinAnswered { .. } => "DeviceJoinAnswered",
            Self::RecoveryKeyMade { .. } => "RecoveryKeyMade",
            Self::DeviceListResult { .. } => "DeviceListResult",
            Self::CommunityHostingResult { .. } => "CommunityHostingResult",
            Self::NetworkStatusResult { .. } => "NetworkStatusResult",
            Self::LendingResult { .. } => "LendingResult",
            Self::IdentityCodeResult { .. } => "IdentityCodeResult",
            Self::ChannelReadMarked { .. } => "ChannelReadMarked",
            Self::ChannelReadStateResult { .. } => "ChannelReadStateResult",
            Self::ChannelActivityResult { .. } => "ChannelActivityResult",
            Self::ChannelTypingResult { .. } => "ChannelTypingResult",
            Self::TypingSettingsResult { .. } => "TypingSettingsResult",
            Self::ChannelAnnotationsResult { .. } => "ChannelAnnotationsResult",
            Self::ChannelAnnotated { .. } => "ChannelAnnotated",
            Self::ChannelSitInResult { .. } => "ChannelSitInResult",
        }
    }

    /// Serialize to JSON bytes
    ///
    /// # Errors
    /// Returns error if serialization fails
    pub fn to_bytes(&self) -> anyhow::Result<Vec<u8>> {
        self.to_bytes_within(MAX_PACKET_SIZE)
    }

    /// Serialize to JSON bytes for a client that takes packets of up to
    /// `max` bytes: [`MAX_PACKET_SIZE`] on the socket and the pipe,
    /// more on the HTTP door (`ResponseSink::max_packet`).
    ///
    /// # Errors
    /// Returns error if serialization fails or the packet is over `max`
    pub fn to_bytes_within(&self, max: usize) -> anyhow::Result<Vec<u8>> {
        let json = serde_json::to_vec(self)?;
        if json.len() > max {
            anyhow::bail!("Packet size {} exceeds maximum {}", json.len(), max);
        }
        Ok(json)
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
    fn test_request_serialization_roundtrip() {
        // Replaced from the retired `RequestPacket::Execute` (audit C4).
        // Round-trip coverage now uses `PrincipalSend` so the test
        // exercises a real post-migration actor-shape envelope.
        let req = RequestPacket::PrincipalSend {
            request_id: 42,
            name: "helper".to_string(),
            message: "Hello".to_string(),
            override_model: Some("gpt-4o".to_string()),
            attachments: Vec::new(),
            send_as: None,
            answers: None,
            reply_to: None,
            about: None,
        };

        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();

        match decoded {
            RequestPacket::PrincipalSend {
                request_id,
                name,
                message,
                override_model,
                ..
            } => {
                assert_eq!(request_id, 42);
                assert_eq!(name, "helper");
                assert_eq!(message, "Hello");
                assert_eq!(override_model, Some("gpt-4o".to_string()));
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_execute_tool_roundtrip() {
        // ADR-061 phase 1: the workflow callback packet mirrors the
        // execution attribution field set — never carries capabilities.
        let req = RequestPacket::ExecuteTool {
            request_id: 7,
            tool_name: "Glob".to_string(),
            params: serde_json::json!({"pattern": "*.rs"}),
            session_key: "agent:researcher:cli:default".to_string(),
            workspace: PathBuf::from("/tmp/workspace"),
            run_token: None,
        };

        let bytes = req.to_bytes().unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains("\"execute_tool\""),
            "expected `execute_tool` in serialized payload, got: {json}"
        );
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::ExecuteTool {
                request_id,
                tool_name,
                params,
                session_key,
                workspace,
                run_token,
            } => {
                assert_eq!(request_id, 7);
                assert_eq!(tool_name, "Glob");
                assert_eq!(params, serde_json::json!({"pattern": "*.rs"}));
                assert_eq!(session_key, "agent:researcher:cli:default");
                assert_eq!(workspace, PathBuf::from("/tmp/workspace"));
                assert_eq!(run_token, None);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_tool_executed_roundtrip() {
        let resp = ResponsePacket::ToolExecuted {
            request_id: 7,
            content: "matches: [\"a.rs\"]".to_string(),
            result: serde_json::json!({"matches": ["a.rs"]}),
            success: true,
            truncated: false,
        };

        let bytes = resp.to_bytes().unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains("\"tool_executed\""),
            "expected `tool_executed` in serialized payload, got: {json}"
        );
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::ToolExecuted {
                request_id,
                content,
                result,
                success,
                truncated,
            } => {
                assert_eq!(request_id, 7);
                assert_eq!(content, "matches: [\"a.rs\"]");
                assert_eq!(result, serde_json::json!({"matches": ["a.rs"]}));
                assert!(success);
                assert!(!truncated);
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// ADR-104 D4: the wire names a client reads the first turn by.
    #[test]
    fn test_principal_setup_status_roundtrip() {
        let req = RequestPacket::PrincipalSetupStatus {
            request_id: 7,
            name: "scout".to_string(),
        };
        let json = String::from_utf8(req.to_bytes().unwrap()).unwrap();
        assert!(json.contains("\"principal_setup_status\""), "{json}");
        assert!(matches!(
            RequestPacket::from_bytes(json.as_bytes()).unwrap(),
            RequestPacket::PrincipalSetupStatus { request_id: 7, .. }
        ));

        let resp = ResponsePacket::PrincipalSetupStatus {
            request_id: 7,
            name: "scout".to_string(),
            boot_state: "genesis_pending".to_string(),
            running: true,
            setup: vec!["Install ripgrep".to_string()],
            steps: vec![SetupStepInfo {
                call_id: "call_1".to_string(),
                tool: "Bash".to_string(),
                line: "Bash: brew install ripgrep".to_string(),
                outcome: None,
            }],
            report: None,
            setup_state: "running".to_string(),
            results: vec![SetupResultInfo {
                step: "Install ripgrep".to_string(),
                status: "pending".to_string(),
                note: None,
            }],
            first_turn_error: Some("no model configured for this call".to_string()),
            bootstrap: vec![BootstrapStepInfo {
                name: "Check Python".to_string(),
                status: "failed".to_string(),
                exit_code: Some(127),
                note: Some("its command exited with 127".to_string()),
                output: Some("python3: not found".to_string()),
            }],
            bootstrap_then: Some("continue".to_string()),
            missing_model: Some("mimo-v2.6-flash".to_string()),
        };
        let run = RequestPacket::PrincipalSetupRun {
            request_id: 8,
            name: "scout".to_string(),
        };
        assert!(String::from_utf8(run.to_bytes().unwrap())
            .unwrap()
            .contains("\"principal_setup_run\""));
        let value: serde_json::Value = serde_json::from_slice(&resp.to_bytes().unwrap()).unwrap();
        assert_eq!(value["setup_state"], "running");
        assert_eq!(value["results"][0]["status"], "pending");
        assert_eq!(value["type"], "principal_setup_status");
        assert_eq!(value["boot_state"], "genesis_pending");
        assert_eq!(value["running"], true);
        // Issue #818: each bootstrap command with how it stands.
        assert_eq!(value["bootstrap"][0]["name"], "Check Python");
        assert_eq!(value["bootstrap"][0]["status"], "failed");
        assert_eq!(value["bootstrap"][0]["exit_code"], 127);
        assert_eq!(value["bootstrap_then"], "continue");
        assert_eq!(value["steps"][0]["line"], "Bash: brew install ripgrep");
        assert!(
            value["steps"][0].get("outcome").is_none(),
            "running: no outcome"
        );
        assert!(value.get("report").is_none(), "no report yet");
        assert_eq!(
            value["first_turn_error"],
            "no model configured for this call"
        );
        assert_eq!(value["missing_model"], "mimo-v2.6-flash");
    }

    #[test]
    fn test_principal_stop_roundtrip() {
        // `peko stop <principal>` — owner thread (peer omitted).
        let req = RequestPacket::PrincipalStop {
            request_id: 1,
            name: "scout".to_string(),
            peer: None,
            main: false,
        };
        let bytes = req.to_bytes().unwrap();
        // The on-wire payload must be the snake_case `principal_stop`
        // variant so a pre-launch CLI never sends an unknown variant to
        // an older daemon.
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains("\"principal_stop\""),
            "expected `principal_stop` in serialized payload, got: {json}"
        );
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalStop {
                request_id,
                name,
                peer,
                main,
            } => {
                assert!(!main && !json.contains("main"), "absent unless set");
                assert_eq!(request_id, 1);
                assert_eq!(name, "scout");
                assert!(peer.is_none());
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_stop_with_peer_roundtrip() {
        // `peko stop <principal> --peer user:alice` — owner stopping
        // another peer's thread.
        let req = RequestPacket::PrincipalStop {
            request_id: 2,
            name: "scout".to_string(),
            peer: Some(peko_auth::ActorRef::User("alice".into())),
            main: true,
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalStop {
                request_id,
                name,
                peer,
                main,
            } => {
                assert!(main);
                assert_eq!(request_id, 2);
                assert_eq!(name, "scout");
                assert_eq!(peer, Some(peko_auth::ActorRef::User("alice".into())));
            }
            _ => panic!("Wrong variant"),
        }
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains(r#""peer":{"kind":"user","id":"alice"}"#),
            "expected peer subject wire form in payload, got: {json}"
        );
    }

    #[test]
    fn test_response_serialization_roundtrip() {
        let resp = ResponsePacket::Text {
            request_id: 42,
            seq: 7,
            chunk: "hello world".to_string(),
        };

        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();

        match decoded {
            ResponsePacket::Text {
                request_id,
                seq,
                chunk,
            } => {
                assert_eq!(request_id, 42);
                assert_eq!(seq, 7);
                assert_eq!(chunk, "hello world");
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// `RunSummary` round-trips with full payload: iterations + usage +
    /// tool_errors all survive serialize → deserialize. Regression for
    /// the variant's `#[serde(default)]` decorations — if a field's
    /// `default` is dropped accidentally, this catches it.
    #[test]
    fn test_run_summary_serialization_roundtrip() {
        let resp = ResponsePacket::RunSummary {
            request_id: 7,
            iterations: 3,
            usage: Some(RunUsageSummary {
                prompt_tokens: 1234,
                completion_tokens: 567,
                total_tokens: 1801,
            }),
            tool_errors: vec![ToolErrorEntry {
                tool_id: "t1".into(),
                tool_name: Some("read_file".into()),
                error_message: "ENOENT".into(),
            }],
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::RunSummary {
                request_id,
                iterations,
                usage,
                tool_errors,
            } => {
                assert_eq!(request_id, 7);
                assert_eq!(iterations, 3);
                let u = usage.expect("usage must round-trip");
                assert_eq!(u.prompt_tokens, 1234);
                assert_eq!(u.completion_tokens, 567);
                assert_eq!(u.total_tokens, 1801);
                assert_eq!(tool_errors.len(), 1);
                assert_eq!(tool_errors[0].tool_name.as_deref(), Some("read_file"));
                assert_eq!(tool_errors[0].error_message, "ENOENT");
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// Empty `RunSummary` (no usage, no errors) still round-trips
    /// cleanly. Mirrors a successful run with zero tool calls and no
    /// usage emitted (e.g. an immediate-error path).
    #[test]
    fn test_run_summary_empty_roundtrip() {
        let resp = ResponsePacket::RunSummary {
            request_id: 1,
            iterations: 0,
            usage: None,
            tool_errors: Vec::new(),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::RunSummary {
                request_id,
                iterations,
                usage,
                tool_errors,
            } => {
                assert_eq!(request_id, 1);
                assert_eq!(iterations, 0);
                assert!(usage.is_none());
                assert!(tool_errors.is_empty());
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// `RunSummary` request_id is extracted via the same helper that
    /// every other variant uses. This is the compile-time enforcement
    /// that we didn't forget to add an arm to the exhaustive
    /// or-pattern in `request_id()`.
    #[test]
    fn test_run_summary_request_id_extraction() {
        let resp = ResponsePacket::RunSummary {
            request_id: 99,
            iterations: 1,
            usage: None,
            tool_errors: Vec::new(),
        };
        assert_eq!(resp.request_id(), 99);
        assert_eq!(resp.variant_name(), "RunSummary");
    }

    #[test]
    fn test_request_id_extraction() {
        let req = RequestPacket::Ping { request_id: 99 };
        assert_eq!(req.request_id(), 99);

        let resp = ResponsePacket::Pong {
            request_id: 99,
            uptime_secs: 10,
            version: "0.1.0".to_string(),
        };
        assert_eq!(resp.request_id(), 99);
    }

    #[test]
    fn test_packet_size_limit() {
        // Create a packet that exceeds the limit
        let huge_chunk = "x".repeat(MAX_PACKET_SIZE + 1000);
        let resp = ResponsePacket::Text {
            request_id: 1,
            seq: 0,
            chunk: huge_chunk,
        };
        assert!(resp.to_bytes().is_err());
    }

    #[test]
    fn test_principal_list_request_roundtrip() {
        let req = RequestPacket::PrincipalList { request_id: 300 };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalList { request_id } => {
                assert_eq!(request_id, 300);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_get_request_roundtrip() {
        let req = RequestPacket::PrincipalGet {
            request_id: 301,
            name: "helper".to_string(),
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalGet { request_id, name } => {
                assert_eq!(request_id, 301);
                assert_eq!(name, "helper");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_list_response_roundtrip() {
        let resp = ResponsePacket::PrincipalList {
            request_id: 600,
            principals: vec![crate::principal::PrincipalSummary {
                local_id: "prin_fixture".into(),
                hub_id: None,
                name: "helper".to_string(),
                display_name: None,
                did: peko_subject::PrincipalDID("did:peko:local:helper".to_string()),
                owner: peko_auth::ActorRef::User("alice".into()),
                description: Some("test principal".to_string()),
                exposure: peko_auth::Exposure::default(),
                status: None,
                preferred_model_id: None,
                avatar: None,
                agent_prompt_count: 0,
                workspace_path: "/tmp/helper".to_string(),
                boot_state: None,
            }],
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalList {
                request_id,
                principals,
            } => {
                assert_eq!(request_id, 600);
                assert_eq!(principals.len(), 1);
                assert_eq!(principals[0].name, "helper");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_get_response_roundtrip() {
        let resp = ResponsePacket::PrincipalGet {
            request_id: 601,
            principal: Some(crate::principal::PrincipalSummary {
                local_id: "prin_fixture".into(),
                hub_id: None,
                name: "helper".to_string(),
                display_name: None,
                did: peko_subject::PrincipalDID("did:peko:local:helper".to_string()),
                owner: peko_auth::ActorRef::User("alice".into()),
                description: None,
                exposure: peko_auth::Exposure::default(),
                status: None,
                preferred_model_id: None,
                avatar: None,
                agent_prompt_count: 2,
                workspace_path: "/tmp/helper".to_string(),
                boot_state: None,
            }),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalGet {
                request_id,
                principal,
            } => {
                assert_eq!(request_id, 601);
                let p = principal.expect("principal should be present");
                assert_eq!(p.name, "helper");
                assert_eq!(p.agent_prompt_count, 2);
            }
            _ => panic!("Wrong variant"),
        }

        // And the miss case — `principal: None` round-trips cleanly.
        let miss = ResponsePacket::PrincipalGet {
            request_id: 602,
            principal: None,
        };
        let bytes = miss.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalGet {
                request_id,
                principal,
            } => {
                assert_eq!(request_id, 602);
                assert!(principal.is_none());
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_model_templates_request_roundtrip() {
        // Pin the request wire shape for the desktop's
        // "Add Model" modal's preset picker. The bare request
        // is just `{ type, request_id }` — no payload — but we round-
        // trip the envelope anyway so a future field addition
        // surfaces as a test diff.
        let req = RequestPacket::ModelTemplates { request_id: 911 };
        let bytes = req.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("model_templates")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(911));

        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::ModelTemplates { request_id } => assert_eq!(request_id, 911),
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_model_templates_response_roundtrip() {
        // Pin the response shape — the desktop's modal
        // picks up `presets[]` with the full model list and
        // context lengths. `headers` is intentionally omitted so the
        // modal only ships the fields it actually renders.
        let resp = ResponsePacket::ModelTemplates {
            request_id: 912,
            presets: vec![ModelPresetInfo {
                id: "anthropic".to_string(),
                display_name: "Anthropic".to_string(),
                api_type: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                requires_key: true,
                default_model: "claude-sonnet-4-5".to_string(),
                models: vec![ModelTemplateInfo {
                    id: "claude-sonnet-4-5".to_string(),
                    display_name: Some("Claude Sonnet 4.5".to_string()),
                    context_length: Some(200_000),
                    max_output_tokens: Some(8_192),
                }],
            }],
        };
        let bytes = resp.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("model_templates")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(912));

        let presets = json
            .get("presets")
            .and_then(|v| v.as_array())
            .expect("response should have a presets array");
        assert_eq!(presets.len(), 1);

        // Field names must match what the desktop's Tauri command
        // projection reads.
        let p = &presets[0];
        assert_eq!(p.get("id").and_then(|v| v.as_str()), Some("anthropic"));
        assert_eq!(
            p.get("display_name").and_then(|v| v.as_str()),
            Some("Anthropic")
        );
        assert_eq!(
            p.get("api_type").and_then(|v| v.as_str()),
            Some("anthropic")
        );
        assert_eq!(
            p.get("base_url").and_then(|v| v.as_str()),
            Some("https://api.anthropic.com")
        );
        assert_eq!(p.get("requires_key").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(
            p.get("default_model").and_then(|v| v.as_str()),
            Some("claude-sonnet-4-5")
        );

        let models = p
            .get("models")
            .and_then(|v| v.as_array())
            .expect("models array");
        assert_eq!(models.len(), 1);
        let m = &models[0];
        assert_eq!(
            m.get("id").and_then(|v| v.as_str()),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            m.get("context_length").and_then(|v| v.as_u64()),
            Some(200_000)
        );
        assert_eq!(
            m.get("max_output_tokens").and_then(|v| v.as_u64()),
            Some(8_192)
        );

        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::ModelTemplates {
                request_id,
                presets,
            } => {
                assert_eq!(request_id, 912);
                assert_eq!(presets.len(), 1);
                assert_eq!(presets[0].id, "anthropic");
                assert_eq!(presets[0].models[0].context_length, Some(200_000));
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_model_add_request_roundtrip() {
        // Pin the request shape for `peko model add` over
        // IPC. All fields are Option / Vec / bool with #[serde(default)]
        // so a bare request (preset mode, no overrides) round-trips
        // without losing defaulting. The handler treats a bare request
        // (no `template`, no `custom`) as an error — same guard as the
        // CLI — but the wire shape is defined either way.
        let req = RequestPacket::ModelAdd {
            request_id: 913,
            args: ModelAddArgs {
                template: Some("anthropic".to_string()),
                name: None,
                display_name: None,
                custom: false,
                api_format: None,
                base_url: None,
                requires_key: None,
                model: vec![],
                key: Some("sk-test".to_string()),
                credential_id: None,
                ..Default::default()
            },
        };
        let bytes = req.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json.get("type").and_then(|v| v.as_str()), Some("model_add"));
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(913));

        let args = json
            .get("args")
            .expect("response should have an args object");
        assert_eq!(
            args.get("template").and_then(|v| v.as_str()),
            Some("anthropic")
        );
        assert_eq!(args.get("custom").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(args.get("key").and_then(|v| v.as_str()), Some("sk-test"));

        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::ModelAdd { request_id, args } => {
                assert_eq!(request_id, 913);
                assert_eq!(args.template.as_deref(), Some("anthropic"));
                assert_eq!(args.key.as_deref(), Some("sk-test"));
                assert!(!args.custom);
                assert!(args.model.is_empty());
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_model_added_response_roundtrip() {
        // Pin the response shape — the desktop uses
        // the returned `model` to refresh its model list
        // without a follow-up list call.
        let resp = ResponsePacket::ModelAdded {
            request_id: 914,
            model: ModelSummary {
                effort: None,
                effort_levels: Vec::new(),
                id: "anthropic".to_string(),
                display_name: "Anthropic".to_string(),
                template_id: Some("anthropic".to_string()),
                api_type: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                model_id: "claude-sonnet-4-5".to_string(),
                context_window: Some(200_000),
                max_output_tokens: Some(8_192),
                headers: Default::default(),
                credential_id: None,
                requires_key: true,
                is_local: false,
                enabled: true,
                spec: None,
                // Phase 2 — no annotation.
                note: None,
            },
        };
        let bytes = resp.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("model_added")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(914));

        let model = json
            .get("model")
            .expect("response should have a model object");
        assert_eq!(model.get("id").and_then(|v| v.as_str()), Some("anthropic"));
        assert_eq!(
            model.get("display_name").and_then(|v| v.as_str()),
            Some("Anthropic")
        );
        assert_eq!(
            model.get("api_format").and_then(|v| v.as_str()),
            Some("anthropic")
        );
        assert_eq!(
            model.get("model_id").and_then(|v| v.as_str()),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            model.get("requires_key").and_then(|v| v.as_bool()),
            Some(true)
        );

        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::ModelAdded { request_id, model } => {
                assert_eq!(request_id, 914);
                assert_eq!(model.id, "anthropic");
                assert!(model.requires_key);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_create_request_roundtrip() {
        // All fields populated — round-trips without losing the
        // optional description field.
        let req = RequestPacket::PrincipalCreate {
            request_id: 302,
            name: "alice".to_string(),
            description: Some("personal assistant".to_string()),
            model_id: "gpt-4o".to_string(),
            seed: Some("name = \"ada\"\n".to_string()),
            seed_path: None,
            seed_from: Some("pekohub:maya/ada@1.0.0".to_string()),
            accept_setup: true,
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalCreate {
                request_id,
                name,
                description,
                model_id,
                seed,
                accept_setup,
                ..
            } => {
                assert!(accept_setup);
                assert_eq!(request_id, 302);
                assert_eq!(name, "alice");
                assert_eq!(description.as_deref(), Some("personal assistant"));
                assert_eq!(model_id, "gpt-4o");
                assert_eq!(seed.as_deref(), Some("name = \"ada\"\n"));
            }
            _ => panic!("Wrong variant"),
        }

        // Minimal payload — name + model_id. `#[serde(default)]` lets
        // older clients omit `description` without breaking the
        // round-trip.
        let minimal = RequestPacket::PrincipalCreate {
            request_id: 303,
            name: "bob".to_string(),
            description: None,
            model_id: "claude-sonnet-4-5".to_string(),
            seed: None,
            seed_path: None,
            seed_from: None,
            accept_setup: false,
        };
        let bytes = minimal.to_bytes().unwrap();
        // Older daemons never see a `seed` key they don't know.
        assert!(!String::from_utf8_lossy(&bytes).contains("seed"));
        assert!(!String::from_utf8_lossy(&bytes).contains("accept_setup"));
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalCreate {
                request_id,
                name,
                description,
                model_id,
                seed,
                accept_setup,
                ..
            } => {
                assert!(!accept_setup, "absent means not accepted");
                assert_eq!(request_id, 303);
                assert!(seed.is_none());
                assert_eq!(name, "bob");
                assert!(description.is_none());
                assert_eq!(model_id, "claude-sonnet-4-5");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_update_request_roundtrip() {
        let req = RequestPacket::PrincipalUpdate {
            request_id: 304,
            name: "alice".to_string(),
            description: Some("updated description".to_string()),
            status: Some("busy".to_string()),
            exposure: Some("public".to_string()),
            preferred_model_id: Some("claude-sonnet-4-5".to_string()),
            avatar: Some("🦊".to_string()),
            display_name: Some("Alice".to_string()),
        };
        let bytes = req.to_bytes().unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains("\"type\":\"principal_update\""),
            "expected principal_update wire tag, got: {json}"
        );
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalUpdate {
                request_id,
                name,
                description,
                status,
                exposure,
                preferred_model_id,
                avatar,
                display_name,
            } => {
                assert_eq!(avatar.as_deref(), Some("🦊"));
                assert_eq!(display_name.as_deref(), Some("Alice"));
                assert_eq!(request_id, 304);
                assert_eq!(name, "alice");
                assert_eq!(description.as_deref(), Some("updated description"));
                assert_eq!(status.as_deref(), Some("busy"));
                assert_eq!(exposure.as_deref(), Some("public"));
                assert_eq!(preferred_model_id.as_deref(), Some("claude-sonnet-4-5"));
            }
            _ => panic!("Wrong variant"),
        }

        // Minimal payload — only the name is required; omitted fields
        // round-trip as None.
        let minimal = RequestPacket::PrincipalUpdate {
            request_id: 305,
            name: "bob".to_string(),
            description: None,
            status: None,
            exposure: None,
            preferred_model_id: None,
            avatar: None,
            display_name: None,
        };
        let bytes = minimal.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalUpdate {
                request_id,
                name,
                description,
                status,
                exposure,
                preferred_model_id,
                avatar,
                display_name,
            } => {
                assert!(avatar.is_none());
                assert!(display_name.is_none());
                assert_eq!(request_id, 305);
                assert_eq!(name, "bob");
                assert!(description.is_none());
                assert!(status.is_none());
                assert!(exposure.is_none());
                assert!(preferred_model_id.is_none());
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_remove_request_roundtrip() {
        let req = RequestPacket::PrincipalRemove {
            request_id: 306,
            name: "alice".to_string(),
        };
        let bytes = req.to_bytes().unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains("\"type\":\"principal_remove\""),
            "expected principal_remove wire tag, got: {json}"
        );
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalRemove { request_id, name } => {
                assert_eq!(request_id, 306);
                assert_eq!(name, "alice");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_updated_response_roundtrip() {
        let resp = ResponsePacket::PrincipalUpdated {
            request_id: 604,
            principal: crate::principal::PrincipalSummary {
                local_id: "prin_fixture".into(),
                hub_id: None,
                name: "alice".to_string(),
                display_name: None,
                did: peko_subject::PrincipalDID("did:peko:local:alice".to_string()),
                owner: peko_auth::ActorRef::User("alice".into()),
                description: Some("updated".to_string()),
                exposure: peko_auth::Exposure::Public,
                status: Some(crate::principal::config::Status::Busy),
                preferred_model_id: None,
                avatar: None,
                agent_prompt_count: 1,
                workspace_path: "/tmp/alice".to_string(),
                boot_state: None,
            },
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalUpdated {
                request_id,
                principal,
            } => {
                assert_eq!(request_id, 604);
                assert_eq!(principal.name, "alice");
                assert_eq!(principal.description.as_deref(), Some("updated"));
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_removed_response_roundtrip() {
        let resp = ResponsePacket::PrincipalRemoved {
            request_id: 605,
            name: "alice".to_string(),
            removed: true,
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalRemoved {
                request_id,
                name,
                removed,
            } => {
                assert_eq!(request_id, 605);
                assert_eq!(name, "alice");
                assert!(removed);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_created_response_roundtrip() {
        let resp = ResponsePacket::PrincipalCreated {
            request_id: 603,
            principal: crate::principal::PrincipalSummary {
                local_id: "prin_fixture".into(),
                hub_id: None,
                name: "alice".to_string(),
                display_name: None,
                did: peko_subject::PrincipalDID("did:peko:local:alice".to_string()),
                owner: peko_auth::ActorRef::User("alice".into()),
                description: Some("personal assistant".to_string()),
                exposure: peko_auth::Exposure::default(),
                status: None,
                preferred_model_id: None,
                avatar: None,
                agent_prompt_count: 1,
                workspace_path: "/tmp/alice".to_string(),
                boot_state: None,
            },
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalCreated {
                request_id,
                principal,
            } => {
                assert_eq!(request_id, 603);
                assert_eq!(principal.name, "alice");
                assert_eq!(principal.agent_prompt_count, 1);
                assert_eq!(principal.description.as_deref(), Some("personal assistant"));
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_credential_list_request_roundtrip() {
        // RP3A: pin the widened wire shape so the desktop's
        // `credential_list` Tauri command can rely on `type`,
        // `request_id`, `namespace`, and `kind` round-trip.
        let req = RequestPacket::CredentialList {
            request_id: 901,
            namespace: Some("provider:openai".to_string()),
            kind: Some("api_key".to_string()),
            include_system: Some(true),
        };
        let bytes = req.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("credential_list")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(901));
        assert_eq!(
            json.get("namespace").and_then(|v| v.as_str()),
            Some("provider:openai")
        );
        assert_eq!(json.get("kind").and_then(|v| v.as_str()), Some("api_key"));

        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::CredentialList {
                request_id,
                namespace,
                kind,
                include_system,
            } => {
                assert_eq!(request_id, 901);
                assert_eq!(namespace.as_deref(), Some("provider:openai"));
                assert_eq!(kind.as_deref(), Some("api_key"));
                assert_eq!(include_system, Some(true));
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_credentials_listed_response_roundtrip() {
        // RP3A: pin the widened response wire shape — id / namespace /
        // name / kind / has_key / last_tested_at / last_tested_ok field
        // names mirror the desktop's `CredentialRow`.
        let resp = ResponsePacket::CredentialsListed {
            request_id: 902,
            providers: vec![
                CredentialRow {
                    id: "id-example".to_string(),
                    namespace: "provider:example".to_string(),
                    name: "default".to_string(),
                    kind: "api_key".to_string(),
                    has_key: true,
                    last_tested_at: Some("2026-07-15T11:48:00Z".to_string()),
                    last_tested_ok: Some(true),
                    system_owned: false,
                    is_referenced: false,
                    referenced_by: Vec::new(),
                },
                CredentialRow {
                    id: "id-openai".to_string(),
                    namespace: "provider:openai".to_string(),
                    name: "default".to_string(),
                    kind: "api_key".to_string(),
                    has_key: false,
                    last_tested_at: None,
                    last_tested_ok: None,
                    system_owned: false,
                    is_referenced: false,
                    referenced_by: Vec::new(),
                },
            ],
        };
        let bytes = resp.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("credentials_listed")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(902));

        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::CredentialsListed {
                request_id,
                providers,
            } => {
                assert_eq!(request_id, 902);
                assert_eq!(providers.len(), 2);
                assert_eq!(providers[0].id, "id-example");
                assert_eq!(providers[0].namespace, "provider:example");
                assert_eq!(providers[0].name, "default");
                assert_eq!(providers[0].kind, "api_key");
                assert!(providers[0].has_key);
                assert_eq!(
                    providers[0].last_tested_at,
                    Some("2026-07-15T11:48:00Z".to_string())
                );
                assert_eq!(providers[0].last_tested_ok, Some(true));
                assert_eq!(providers[1].id, "id-openai");
                assert_eq!(providers[1].namespace, "provider:openai");
                assert!(!providers[1].has_key);
                assert!(providers[1].last_tested_at.is_none());
                assert!(providers[1].last_tested_ok.is_none());
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_model_test_request_roundtrip() {
        // Model-first: live-model-test is keyed by catalog model id.
        let req = RequestPacket::ModelTest {
            request_id: 911,
            id: "example-model".to_string(),
        };
        let bytes = req.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("model_test")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(911));
        assert_eq!(
            json.get("id").and_then(|v| v.as_str()),
            Some("example-model")
        );

        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::ModelTest { request_id, id } => {
                assert_eq!(request_id, 911);
                assert_eq!(id, "example-model");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_model_tested_response_roundtrip() {
        let resp = ResponsePacket::ModelTested {
            request_id: 912,
            id: "anthropic".to_string(),
            ok: false,
            message: "HTTP 401: invalid api key".to_string(),
            latency_ms: 187,
            http_status: Some(401),
            model_used: Some("claude-haiku-4-5".to_string()),
            tested_at: "2026-07-15T11:48:00Z".to_string(),
        };
        let bytes = resp.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("model_tested")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(912));
        assert_eq!(json.get("id").and_then(|v| v.as_str()), Some("anthropic"));
        assert_eq!(json.get("ok").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(
            json.get("message").and_then(|v| v.as_str()),
            Some("HTTP 401: invalid api key")
        );
        assert_eq!(json.get("latency_ms").and_then(|v| v.as_u64()), Some(187));
        assert_eq!(json.get("http_status").and_then(|v| v.as_u64()), Some(401));
        assert_eq!(
            json.get("model_used").and_then(|v| v.as_str()),
            Some("claude-haiku-4-5")
        );
        assert_eq!(
            json.get("tested_at").and_then(|v| v.as_str()),
            Some("2026-07-15T11:48:00Z")
        );

        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::ModelTested {
                request_id,
                id,
                ok,
                message,
                latency_ms,
                http_status,
                model_used,
                tested_at,
            } => {
                assert_eq!(request_id, 912);
                assert_eq!(id, "anthropic");
                assert!(!ok);
                assert_eq!(message, "HTTP 401: invalid api key");
                assert_eq!(latency_ms, 187);
                assert_eq!(http_status, Some(401));
                assert_eq!(model_used.as_deref(), Some("claude-haiku-4-5"));
                assert_eq!(tested_at, "2026-07-15T11:48:00Z");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_credential_set_request_roundtrip() {
        let req = RequestPacket::CredentialSet {
            request_id: 921,
            namespace: "provider:example".to_string(),
            name: "default".to_string(),
            kind: "api_key".to_string(),
            material: "sk-test-123".to_string(),
            metadata: Some(serde_json::json!({ "foo": "bar" })),
            replace_on: None,
        };
        let bytes = req.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("credential_set")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(921));
        assert_eq!(
            json.get("namespace").and_then(|v| v.as_str()),
            Some("provider:example")
        );
        assert_eq!(json.get("name").and_then(|v| v.as_str()), Some("default"));
        assert_eq!(json.get("kind").and_then(|v| v.as_str()), Some("api_key"));
        assert_eq!(
            json.get("material").and_then(|v| v.as_str()),
            Some("sk-test-123")
        );
        assert_eq!(
            json.get("metadata")
                .and_then(|v| v.as_object())
                .map(|m| m.len()),
            Some(1)
        );

        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::CredentialSet {
                request_id,
                namespace,
                name,
                kind,
                material,
                metadata,
                replace_on,
            } => {
                assert_eq!(request_id, 921);
                assert_eq!(namespace, "provider:example");
                assert_eq!(name, "default");
                assert_eq!(kind, "api_key");
                assert_eq!(material, "sk-test-123");
                assert_eq!(
                    metadata
                        .as_ref()
                        .and_then(|m| m.get("foo").and_then(|v| v.as_str())),
                    Some("bar")
                );
                assert!(replace_on.is_none());
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// Pin the `credential_set_done` response wire shape. The
    /// desktop's Tauri command consumes this and updates its local
    /// UI without re-issuing a `credential_list` round-trip, so the
    /// `id` echo is part of the contract.
    #[test]
    fn test_credential_set_done_response_roundtrip() {
        let resp = ResponsePacket::CredentialSetDone {
            request_id: 922,
            id: "id-example".to_string(),
            rewired_models: 0,
        };
        let bytes = resp.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("credential_set_done")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(922));
        assert_eq!(json.get("id").and_then(|v| v.as_str()), Some("id-example"));

        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::CredentialSetDone {
                request_id,
                id,
                rewired_models,
            } => {
                assert_eq!(request_id, 922);
                assert_eq!(id, "id-example");
                assert_eq!(rewired_models, 0);
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// Mirror of `test_credential_set_request_roundtrip` for the
    /// delete variant. The desktop's `credential_delete` Tauri
    /// command has the same timeout pathology as `credential_set`
    /// without a registered handler.
    #[test]
    fn test_credential_delete_request_roundtrip() {
        let req = RequestPacket::CredentialDelete {
            request_id: 931,
            id: "id-example".to_string(),
            force: false,
        };
        let bytes = req.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("credential_delete")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(931));
        assert_eq!(json.get("id").and_then(|v| v.as_str()), Some("id-example"));

        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::CredentialDelete {
                request_id,
                id,
                force,
            } => {
                assert_eq!(request_id, 931);
                assert_eq!(id, "id-example");
                assert!(!force);
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// Pin the `credential_deleted` response wire shape.
    #[test]
    fn test_credential_deleted_response_roundtrip() {
        let resp = ResponsePacket::CredentialDeleted {
            request_id: 932,
            id: "id-example".to_string(),
            broken_references: 0,
        };
        let bytes = resp.to_bytes().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json.get("type").and_then(|v| v.as_str()),
            Some("credential_deleted")
        );
        assert_eq!(json.get("request_id").and_then(|v| v.as_u64()), Some(932));
        assert_eq!(json.get("id").and_then(|v| v.as_str()), Some("id-example"));

        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::CredentialDeleted {
                request_id,
                id,
                broken_references,
            } => {
                assert_eq!(request_id, 932);
                assert_eq!(id, "id-example");
                assert_eq!(broken_references, 0);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_import_preview_request_roundtrip() {
        let req = RequestPacket::PrincipalImportPreview {
            request_id: 303,
            file_path: "/tmp/test.peko".to_string(),
            name: Some("renamed".to_string()),
            force: false,
            rotate_keys: true,
        };
        let bytes = req.to_bytes().unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(
            json.contains("\"type\":\"principal_import_preview\""),
            "expected principal_import_preview wire tag, got: {json}"
        );
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalImportPreview {
                request_id,
                file_path,
                name,
                force,
                rotate_keys,
            } => {
                assert_eq!(request_id, 303);
                assert_eq!(file_path, "/tmp/test.peko");
                assert_eq!(name, Some("renamed".to_string()));
                assert!(!force);
                assert!(rotate_keys);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_import_previewed_response_roundtrip() {
        let resp = ResponsePacket::PrincipalImportPreviewed {
            request_id: 603,
            name: "preview-principal".to_string(),
            version: "1.0.0".to_string(),
            did: "did:peko:local:preview".to_string(),
            description: Some("A preview test principal".to_string()),
            agents: vec!["primary".to_string(), "researcher".to_string()],
            inventory: crate::registry::packaging::ExecutableInventory::from_files(
                "did:peko:local:preview",
                &std::collections::HashMap::new(),
            ),
            manifest_checksum: "sha256:test".into(),
            validation_errors: vec![],
            validation_warnings: vec!["Unencrypted keys".to_string()],
        };
        let bytes = resp.to_bytes().unwrap();
        let json = std::str::from_utf8(&bytes).unwrap();
        assert!(!json.contains("required_capabilities"));
        assert!(!json.contains("extensions"));
        assert!(
            json.contains("\"type\":\"principal_import_previewed\""),
            "expected principal_import_previewed wire tag, got: {json}"
        );
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalImportPreviewed {
                request_id,
                name,
                version,
                did,
                description,
                agents,
                inventory,
                manifest_checksum,
                validation_errors,
                validation_warnings,
            } => {
                assert_eq!(request_id, 603);
                assert_eq!(name, "preview-principal");
                assert_eq!(version, "1.0.0");
                assert_eq!(did, "did:peko:local:preview");
                assert_eq!(description, Some("A preview test principal".to_string()));
                assert_eq!(
                    agents,
                    vec!["primary".to_string(), "researcher".to_string()]
                );
                assert_eq!(inventory.did, "did:peko:local:preview");
                assert_eq!(manifest_checksum, "sha256:test");
                assert!(validation_errors.is_empty());
                assert_eq!(validation_warnings, vec!["Unencrypted keys".to_string()]);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn principal_import_drops_legacy_negotiation_fields() {
        let request = RequestPacket::from_bytes(
            br#"{"type":"principal_import","request_id":1,"file_path":"/tmp/p.peko","name":null,"force":false,"selected_capabilities":["tool:Bash"],"expected_manifest_checksum":"sha256:preview"}"#,
        )
        .unwrap();
        match &request {
            RequestPacket::PrincipalImport {
                expected_manifest_checksum,
                rotate_keys,
                ..
            } => {
                assert_eq!(
                    expected_manifest_checksum.as_deref(),
                    Some("sha256:preview")
                );
                assert!(!rotate_keys, "older clients import without rotating");
            }
            _ => panic!("wrong packet"),
        }
        let encoded = String::from_utf8(request.to_bytes().unwrap()).unwrap();
        assert!(!encoded.contains("selected_capabilities"));
    }

    #[test]
    fn test_crud_request_ids() {
        let req_principal_list = RequestPacket::PrincipalList { request_id: 1 };
        assert_eq!(req_principal_list.request_id(), 1);

        let req_principal_get = RequestPacket::PrincipalGet {
            request_id: 2,
            name: "helper".to_string(),
        };
        assert_eq!(req_principal_get.request_id(), 2);

        let req_principal_update = RequestPacket::PrincipalUpdate {
            request_id: 3,
            name: "helper".to_string(),
            description: None,
            status: None,
            exposure: None,
            preferred_model_id: None,
            avatar: None,
            display_name: None,
        };
        assert_eq!(req_principal_update.request_id(), 3);

        let req_principal_remove = RequestPacket::PrincipalRemove {
            request_id: 4,
            name: "helper".to_string(),
        };
        assert_eq!(req_principal_remove.request_id(), 4);
    }

    #[test]
    fn test_crud_response_ids() {
        let resp_principal_list = ResponsePacket::PrincipalList {
            request_id: 10,
            principals: vec![],
        };
        assert_eq!(resp_principal_list.request_id(), 10);

        let resp_principal_get = ResponsePacket::PrincipalGet {
            request_id: 11,
            principal: None,
        };
        assert_eq!(resp_principal_get.request_id(), 11);

        let resp_principal_updated = ResponsePacket::PrincipalUpdated {
            request_id: 12,
            principal: crate::principal::PrincipalSummary {
                local_id: "prin_fixture".into(),
                hub_id: None,
                name: "helper".to_string(),
                display_name: None,
                did: peko_subject::PrincipalDID("did:peko:local:helper".to_string()),
                owner: peko_auth::ActorRef::User("alice".into()),
                description: None,
                exposure: peko_auth::Exposure::default(),
                status: None,
                preferred_model_id: None,
                avatar: None,
                agent_prompt_count: 0,
                workspace_path: "/tmp/helper".to_string(),
                boot_state: None,
            },
        };
        assert_eq!(resp_principal_updated.request_id(), 12);

        let resp_principal_removed = ResponsePacket::PrincipalRemoved {
            request_id: 13,
            name: "helper".to_string(),
            removed: true,
        };
        assert_eq!(resp_principal_removed.request_id(), 13);
    }

    #[test]
    fn test_system_status_request_roundtrip() {
        let req = RequestPacket::SystemStatus { request_id: 900 };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::SystemStatus { request_id } => {
                assert_eq!(request_id, 900);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_system_doctor_request_roundtrip() {
        let req = RequestPacket::SystemDoctor { request_id: 901 };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::SystemDoctor { request_id } => {
                assert_eq!(request_id, 901);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_system_status_response_roundtrip() {
        let resp = ResponsePacket::SystemStatus {
            request_id: 902,
            version: "1.0.0".to_string(),
            uptime_secs: 12345,
            degraded: false,
            instance_count: 3,
            ready: true,
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::SystemStatus {
                request_id,
                version,
                uptime_secs,
                degraded,
                instance_count,
                ready,
            } => {
                assert_eq!(request_id, 902);
                assert_eq!(version, "1.0.0");
                assert_eq!(uptime_secs, 12345);
                assert!(!degraded);
                assert_eq!(instance_count, 3);
                assert!(ready);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_system_doctor_response_roundtrip() {
        let resp = ResponsePacket::SystemDoctor {
            request_id: 903,
            checks: vec![
                DoctorCheck {
                    name: "daemon_ready".to_string(),
                    status: "pass".to_string(),
                    message: "Engine is ready".to_string(),
                    suggestion: None,
                },
                DoctorCheck {
                    name: "not_degraded".to_string(),
                    status: "warn".to_string(),
                    message: "Engine is in degraded mode".to_string(),
                    suggestion: Some("Restart daemon".to_string()),
                },
            ],
            passed: 1,
            failed: 0,
            warnings: 1,
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::SystemDoctor {
                request_id,
                checks,
                passed,
                failed,
                warnings,
            } => {
                assert_eq!(request_id, 903);
                assert_eq!(checks.len(), 2);
                assert_eq!(checks[0].name, "daemon_ready");
                assert_eq!(checks[0].status, "pass");
                assert_eq!(checks[1].name, "not_degraded");
                assert_eq!(checks[1].status, "warn");
                assert_eq!(checks[1].suggestion, Some("Restart daemon".to_string()));
                assert_eq!(passed, 1);
                assert_eq!(failed, 0);
                assert_eq!(warnings, 1);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_system_request_ids() {
        let req_status = RequestPacket::SystemStatus { request_id: 1 };
        assert_eq!(req_status.request_id(), 1);

        let req_doctor = RequestPacket::SystemDoctor { request_id: 2 };
        assert_eq!(req_doctor.request_id(), 2);
    }

    #[test]
    fn test_system_response_ids() {
        let resp_status = ResponsePacket::SystemStatus {
            request_id: 10,
            version: "0.1.0".to_string(),
            uptime_secs: 0,
            degraded: false,
            instance_count: 0,
            ready: false,
        };
        assert_eq!(resp_status.request_id(), 10);

        let resp_doctor = ResponsePacket::SystemDoctor {
            request_id: 11,
            checks: vec![],
            passed: 0,
            failed: 0,
            warnings: 0,
        };
        assert_eq!(resp_doctor.request_id(), 11);
    }

    #[test]
    fn test_authenticated_request_roundtrip() {
        // Critical path: auth envelope + request packet must serialize together
        let envelope = AuthenticatedRequest {
            auth: AuthHeader {
                credential: AuthCredential::ApiKey("pkr_testkey123".to_string()),
            },
            packet: RequestPacket::Ping { request_id: 7 },
        };

        let json = serde_json::to_vec(&envelope).unwrap();
        let decoded: AuthenticatedRequest = serde_json::from_slice(&json).unwrap();

        assert_eq!(decoded.packet.request_id(), 7);
        match decoded.auth.credential {
            AuthCredential::ApiKey(key) => assert_eq!(key, "pkr_testkey123"),
            other => panic!("Expected ApiKey, got: {:?}", other),
        }
    }

    #[test]
    fn test_authenticated_request_jwt_roundtrip() {
        let envelope = AuthenticatedRequest {
            auth: AuthHeader {
                credential: AuthCredential::Jwt("eyJhbGciOiJIUzI1NiJ9.test".to_string()),
            },
            packet: RequestPacket::SystemStatus { request_id: 8 },
        };

        let json = serde_json::to_vec(&envelope).unwrap();
        let decoded: AuthenticatedRequest = serde_json::from_slice(&json).unwrap();

        assert_eq!(decoded.packet.request_id(), 8);
        match decoded.auth.credential {
            AuthCredential::Jwt(token) => {
                assert_eq!(token, "eyJhbGciOiJIUzI1NiJ9.test")
            }
            other => panic!("Expected Jwt, got: {:?}", other),
        }
    }

    #[test]
    fn test_authenticated_request_none_defaults() {
        // Bare RequestPacket deserialized as AuthenticatedRequest should have None auth
        let packet = RequestPacket::Ping { request_id: 9 };
        let json = serde_json::to_vec(&packet).unwrap();
        let decoded: AuthenticatedRequest = serde_json::from_slice(&json).unwrap();

        assert_eq!(decoded.packet.request_id(), 9);
        match decoded.auth.credential {
            AuthCredential::None => (), // Expected
            other => panic!("Expected None credential for bare packet, got: {:?}", other),
        }
    }

    // -- issue #30: `RequestPacket::resolved_subject` --

    fn grant_pkt(subject: peko_auth::ActorRef) -> RequestPacket {
        RequestPacket::PrincipalGrantPermission {
            request_id: 1,
            name: "p".into(),
            subject,
            permission: peko_auth::ownership::Permission::Chat,
        }
    }

    #[test]
    fn test_resolved_subject_canonical_shape() {
        // The grant carries the subject directly (ADR-039). The
        // resolver just clones it out.
        let pkt = grant_pkt(peko_auth::ActorRef::Principal("helper".into()));
        assert_eq!(
            pkt.resolved_subject(),
            peko_auth::ActorRef::Principal("helper".into())
        );
    }

    #[test]
    fn test_resolved_subject_public_variant() {
        // Public revoke via canonical Public.
        let pkt = RequestPacket::PrincipalRevokePermission {
            request_id: 1,
            name: "p".into(),
            subject: peko_auth::ActorRef::Public,
            permission: peko_auth::ownership::Permission::Chat,
        };
        assert_eq!(pkt.resolved_subject(), peko_auth::ActorRef::Public);
    }

    #[test]
    fn test_resolved_subject_non_grant_revoke_returns_sentinel() {
        // Any non-grant/revoke variant must not panic — returns a
        // sentinel `ActorRef::User("")` that the caller can ignore.
        let pkt = RequestPacket::Ping { request_id: 1 };
        assert_eq!(pkt.resolved_subject(), peko_auth::ActorRef::User("".into()));
    }

    #[test]
    fn test_grant_serialization_carries_subject_inline() {
        // After issue #30, the grant carries the `ActorRef` directly —
        // no legacy `subject_id` / `subject_type` fields exist on the
        // wire anymore. The wire must serialize `subject` and not the
        // dropped fields.
        let pkt = grant_pkt(peko_auth::ActorRef::Principal("helper".into()));
        let json = serde_json::to_string(&pkt).unwrap();
        assert!(
            json.contains("\"subject\""),
            "new-shape serialization must carry `subject`, got: {json}"
        );
        assert!(
            !json.contains("subject_id") && !json.contains("subject_type"),
            "new-shape serialization must not contain legacy fields, got: {json}"
        );
    }

    #[test]
    fn test_variant_name_does_not_leak_payload() {
        // Construct a response that contains a large binary-like payload.
        let resp = ResponsePacket::Text {
            request_id: 1,
            seq: 0,
            chunk: "sensitive-binary-payload-abc123".to_string(),
        };

        let name = resp.variant_name();
        let err = crate::ipc::unexpected_response(&resp);
        let err_msg = format!("{err}");

        assert_eq!(name, "Text");
        assert!(
            err_msg.contains("Text"),
            "error should name the variant: {err_msg}"
        );
        assert!(
            !err_msg.contains("sensitive-binary-payload"),
            "error must not leak payload: {err_msg}"
        );
        assert!(
            !err_msg.contains("chunk"),
            "error must not leak field names: {err_msg}"
        );
    }

    // ─── Principal operations tests ─────────────────────────────────

    /// ADR-088: a send without `attachments` (every pre-088 client)
    /// decodes to none, and a log row without attachments omits the key.
    #[test]
    fn attachments_default_to_none_on_the_wire() {
        let req: RequestPacket = serde_json::from_str(
            r#"{"type":"principal_send_stream","request_id":1,"name":"juno","message":"hi"}"#,
        )
        .unwrap();
        let RequestPacket::PrincipalSendStream { attachments, .. } = req else {
            panic!("wrong variant");
        };
        assert!(attachments.is_empty());

        let row = PrincipalLogMessage::new(peko_auth::ActorRef::User("local".into()), "hi", None);
        assert!(!serde_json::to_string(&row).unwrap().contains("attachments"));
    }

    /// ADR-155 D3: `about` rides both sends, and is absent from the wire
    /// when a message is about nothing else.
    #[test]
    fn a_send_may_be_about_a_message_elsewhere() {
        for ty in ["principal_send", "principal_send_stream"] {
            let raw = format!(
                r#"{{"type":"{ty}","request_id":1,"name":"juno","message":"what does this say?","about":{{"channel_id":"dm_x","msg_id":"msg_1"}}}}"#
            );
            let req: RequestPacket = serde_json::from_str(&raw).unwrap();
            let (RequestPacket::PrincipalSend { about, .. }
            | RequestPacket::PrincipalSendStream { about, .. }) = &req
            else {
                panic!("wrong variant");
            };
            assert_eq!(
                about.as_ref(),
                Some(&About {
                    channel_id: "dm_x".into(),
                    msg_id: Some("msg_1".into())
                })
            );
            // §2b: about a conversation alone.
            let raw = format!(
                r#"{{"type":"{ty}","request_id":1,"name":"juno","message":"catch me up","about":{{"channel_id":"dm_x"}}}}"#
            );
            let alone: RequestPacket = serde_json::from_str(&raw).unwrap();
            let (RequestPacket::PrincipalSend { about, .. }
            | RequestPacket::PrincipalSendStream { about, .. }) = &alone
            else {
                panic!("wrong variant");
            };
            assert_eq!(about.as_ref().unwrap().msg_id, None);
            assert!(serde_json::to_string(&alone)
                .unwrap()
                .contains(r#""about":{"channel_id":"dm_x"}"#));
            assert!(serde_json::to_string(&req)
                .unwrap()
                .contains(r#""about":{"channel_id":"dm_x","msg_id":"msg_1"}"#));
        }
        let plain: RequestPacket = serde_json::from_str(
            r#"{"type":"principal_send_stream","request_id":1,"name":"juno","message":"hi"}"#,
        )
        .unwrap();
        assert!(!serde_json::to_string(&plain).unwrap().contains("about"));
        // A log row carries `about` only when its post does.
        let mut row =
            PrincipalLogMessage::new(peko_auth::ActorRef::User("local".into()), "hi", None);
        assert!(!serde_json::to_string(&row).unwrap().contains("about"));
        row.about = Some(About {
            channel_id: "dm_x".into(),
            msg_id: None,
        });
        assert!(serde_json::to_string(&row)
            .unwrap()
            .contains(r#""about":{"channel_id":"dm_x"}"#));
        // A read-state row without annotations says nothing of them.
        let row = ChannelReadInfo {
            channel: peko_protocol::channel::ChannelId::parse("chan_aaaaaaaa").unwrap(),
            kind: peko_protocol::channel::ConversationKind::Group,
            peer: None,
            unread: 0,
            read: None,
            last_at: None,
            annotations_rev: 0,
            sit_in: None,
        };
        assert!(!serde_json::to_string(&row)
            .unwrap()
            .contains("annotations_rev"));
        let row = ChannelReadInfo {
            annotations_rev: 4,
            ..row
        };
        assert!(serde_json::to_string(&row)
            .unwrap()
            .contains(r#""annotations_rev":4"#));
    }

    #[test]
    fn test_principal_send_request_roundtrip() {
        let req = RequestPacket::PrincipalSend {
            request_id: 5000,
            name: "helper".to_string(),
            message: "hello".to_string(),
            override_model: Some("gpt-4o".to_string()),
            attachments: Vec::new(),
            send_as: None,
            answers: None,
            reply_to: None,
            about: None,
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalSend {
                request_id,
                name,
                message,
                override_model,
                ..
            } => {
                assert_eq!(request_id, 5000);
                assert_eq!(name, "helper");
                assert_eq!(message, "hello");
                assert_eq!(override_model, Some("gpt-4o".to_string()));
            }
            _ => panic!("Wrong variant"),
        }
    }

    /// `principal_send_stream` round-trips losslessly through the
    /// JSON wire format, so the desktop and the daemon can negotiate
    /// the streaming variant without a separate codec.
    #[test]
    fn test_principal_send_stream_request_roundtrip() {
        let req = RequestPacket::PrincipalSendStream {
            request_id: 5100,
            name: "helper".to_string(),
            message: "stream please".to_string(),
            override_model: Some("claude-haiku-4-5".to_string()),
            attachments: Vec::new(),
            send_as: None,
            answers: None,
            reply_to: None,
            about: None,
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalSendStream {
                request_id,
                name,
                message,
                override_model,
                ..
            } => {
                assert_eq!(request_id, 5100);
                assert_eq!(name, "helper");
                assert_eq!(message, "stream please");
                assert_eq!(override_model, Some("claude-haiku-4-5".to_string()));
            }
            _ => panic!("Wrong variant"),
        }
        // The wire tag must match the CLI spelling so the desktop
        // can route the JSON packet to the right daemon handler.
        let raw = String::from_utf8(bytes).unwrap();
        assert!(
            raw.contains("\"type\":\"principal_send_stream\""),
            "wire tag missing: {raw}"
        );
    }

    /// Streaming chunk packets carry the request_id and a single
    /// delta string. Multiple chunks are expected on the wire before
    /// a `PrincipalSentDone` settles the run.
    #[test]
    fn test_principal_sent_chunk_roundtrip() {
        let resp = ResponsePacket::PrincipalSentChunk {
            request_id: 5100,
            delta: "Hello, ".to_string(),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalSentChunk { request_id, delta } => {
                assert_eq!(request_id, 5100);
                assert_eq!(delta, "Hello, ");
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(raw.contains("\"type\":\"principal_sent_chunk\""));
    }

    /// Content-free iteration boundary marker used by clients to break
    /// assistant text into one bubble per agentic iteration.
    #[test]
    fn test_principal_sent_iteration_roundtrip() {
        let resp = ResponsePacket::PrincipalSentIteration {
            request_id: 5100,
            iteration: 3,
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalSentIteration {
                request_id,
                iteration,
            } => {
                assert_eq!(request_id, 5100);
                assert_eq!(iteration, 3);
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(raw.contains("\"type\":\"principal_sent_iteration\""));
    }

    /// Final streaming packet carries the full final answer (same
    /// content the non-streaming `PrincipalSent` would have returned).
    #[test]
    fn test_principal_sent_done_roundtrip() {
        let resp = ResponsePacket::PrincipalSentDone {
            request_id: 5100,
            content: "Hello, world!".to_string(),
            options: Vec::new(),
            ask: None,
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalSentDone {
                request_id,
                content,
                options,
                ask,
            } => {
                assert_eq!(request_id, 5100);
                assert_eq!(content, "Hello, world!");
                assert!(options.is_empty());
                assert!(ask.is_none());
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(raw.contains("\"type\":\"principal_sent_done\""));
        assert!(!raw.contains("options"), "no options, no field: {raw}");

        // ADR-093: suggested replies ride along when there are some.
        let with_options = ResponsePacket::PrincipalSentDone {
            request_id: 5101,
            content: "Ship today?".to_string(),
            options: vec!["Ship it".into(), "Hold off".into()],
            ask: None,
        };
        let decoded = ResponsePacket::from_bytes(&with_options.to_bytes().unwrap()).unwrap();
        let ResponsePacket::PrincipalSentDone { options, .. } = decoded else {
            panic!("Wrong variant");
        };
        assert_eq!(options, ["Ship it", "Hold off"]);
    }

    #[test]
    fn test_principal_export_request_roundtrip() {
        let req = RequestPacket::PrincipalExport {
            request_id: 5001,
            name: "helper".to_string(),
            output: Some("/tmp/helper.peko".to_string()),
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalExport {
                request_id,
                name,
                output,
            } => {
                assert_eq!(request_id, 5001);
                assert_eq!(name, "helper");
                assert_eq!(output, Some("/tmp/helper.peko".to_string()));
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_grant_permission_request_roundtrip() {
        let req = RequestPacket::PrincipalGrantPermission {
            request_id: 5002,
            name: "helper".to_string(),
            subject: peko_auth::ActorRef::User("bob".into()),
            permission: peko_auth::ownership::Permission::Chat,
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalGrantPermission {
                request_id,
                name,
                subject,
                permission,
            } => {
                assert_eq!(request_id, 5002);
                assert_eq!(name, "helper");
                assert_eq!(subject, peko_auth::ActorRef::User("bob".into()));
                assert_eq!(permission, peko_auth::ownership::Permission::Chat);
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_set_status_request_roundtrip() {
        let req = RequestPacket::PrincipalSetStatus {
            request_id: 5003,
            name: "helper".to_string(),
            status: "busy".to_string(),
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalSetStatus {
                request_id,
                name,
                status,
            } => {
                assert_eq!(request_id, 5003);
                assert_eq!(name, "helper");
                assert_eq!(status, "busy");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_register_request_roundtrip() {
        let req = RequestPacket::PrincipalRegister {
            request_id: 5004,
            name: "helper".to_string(),
            exposure: "private".to_string(),
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalRegister {
                request_id,
                name,
                exposure,
                ..
            } => {
                assert_eq!(request_id, 5004);
                assert_eq!(name, "helper");
                assert_eq!(exposure, "private");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_status_updated_response_roundtrip() {
        let resp = ResponsePacket::PrincipalStatusUpdated {
            request_id: 6001,
            name: "helper".to_string(),
            status: "online".to_string(),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalStatusUpdated {
                request_id,
                name,
                status,
            } => {
                assert_eq!(request_id, 6001);
                assert_eq!(name, "helper");
                assert_eq!(status, "online");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_exposure_updated_response_roundtrip() {
        let resp = ResponsePacket::PrincipalRegistrationUpdated {
            local_id: "prin_test".into(),
            hub_id: Some("hub_test".into()),
            request_id: 6002,
            name: "helper".to_string(),
            exposure: "public".to_string(),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalRegistrationUpdated {
                request_id,
                name,
                exposure,
                ..
            } => {
                assert_eq!(request_id, 6002);
                assert_eq!(name, "helper");
                assert_eq!(exposure, "public");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_sent_response_roundtrip() {
        let resp = ResponsePacket::PrincipalSent {
            request_id: 6000,
            content: "hi there".to_string(),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalSent {
                request_id,
                content,
            } => {
                assert_eq!(request_id, 6000);
                assert_eq!(content, "hi there");
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_log_request_roundtrip() {
        // `peko log` IPC shape. The wire tag must match the CLI spelling
        // and round-trip must preserve `peer`, `limit`, `since_secs`,
        // and `cursor` (defaulted when omitted).
        let req = RequestPacket::PrincipalLog {
            request_id: 5200,
            name: "helper".to_string(),
            peer: Some(peko_auth::ActorRef::User("alice".into())),
            limit: Some(100),
            since_secs: Some(86_400),
            cursor: None,
            query: None,
            author: None,
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalLog {
                request_id,
                name,
                peer,
                limit,
                since_secs,
                cursor,
                ..
            } => {
                assert_eq!(request_id, 5200);
                assert_eq!(name, "helper");
                assert_eq!(peer, Some(peko_auth::ActorRef::User("alice".into())));
                assert_eq!(limit, Some(100));
                assert_eq!(since_secs, Some(86_400));
                assert_eq!(cursor, None);
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(
            raw.contains("\"type\":\"principal_log\""),
            "wire tag missing: {raw}"
        );
    }

    #[test]
    fn principal_log_message_round_trips_with_camel_case_metadata() {
        let message = PrincipalLogMessage::new(
            peko_auth::ActorRef::User("local".into()),
            "hello",
            Some("request-1".to_string()),
        );

        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["schemaVersion"], PRINCIPAL_LOG_SCHEMA_VERSION);
        assert_eq!(value["correlationId"], "request-1");
        assert_eq!(
            serde_json::from_value::<PrincipalLogMessage>(value).unwrap(),
            message
        );
    }

    #[test]
    fn test_principal_log_response_roundtrip() {
        // Response shape: resolved peer, messages array, next_cursor,
        // has_more. Pre-launch clean cutover from session_id/events/
        // truncated.
        let resp = ResponsePacket::PrincipalLog {
            request_id: 6200,
            name: "helper".to_string(),
            peer: peko_auth::ActorRef::User("alice".into()),
            messages: vec![PrincipalLogMessage::new(
                peko_auth::ActorRef::User("alice".into()),
                "hi",
                None,
            )],
            next_cursor: Some("opaque-cursor".to_string()),
            has_more: true,
            run_failure: Some(RunFailureInfo {
                at: "2026-10-31T10:42:00+00:00".to_string(),
                kind: "provider_unreachable".to_string(),
                message: "error sending request".to_string(),
                next_attempt_at: Some("2026-10-31T10:43:00+00:00".to_string()),
            }),
            channel: None,
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalLog {
                request_id,
                name,
                peer,
                messages,
                next_cursor,
                has_more,
                run_failure,
                ..
            } => {
                assert_eq!(run_failure.unwrap().kind, "provider_unreachable");
                assert_eq!(request_id, 6200);
                assert_eq!(name, "helper");
                assert_eq!(peer, peko_auth::ActorRef::User("alice".into()));
                assert_eq!(messages.len(), 1);
                assert_eq!(messages[0].text, "hi");
                assert_eq!(next_cursor.as_deref(), Some("opaque-cursor"));
                assert!(has_more);
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(
            raw.contains("\"type\":\"principal_log\""),
            "wire tag missing: {raw}"
        );
    }

    #[test]
    fn test_principal_log_watch_request_roundtrip() {
        // `peko log --watch` IPC shape: snake_case wire tag, peer +
        // since_cursor preserved, both defaultable when omitted.
        let req = RequestPacket::PrincipalLogWatch {
            request_id: 5300,
            name: "helper".to_string(),
            peer: Some(peko_auth::ActorRef::User("alice".into())),
            since_cursor: Some("42".to_string()),
        };
        let bytes = req.to_bytes().unwrap();
        let decoded = RequestPacket::from_bytes(&bytes).unwrap();
        match decoded {
            RequestPacket::PrincipalLogWatch {
                request_id,
                name,
                peer,
                since_cursor,
            } => {
                assert_eq!(request_id, 5300);
                assert_eq!(name, "helper");
                assert_eq!(peer, Some(peko_auth::ActorRef::User("alice".into())));
                assert_eq!(since_cursor.as_deref(), Some("42"));
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(
            raw.contains("\"type\":\"principal_log_watch\""),
            "wire tag missing: {raw}"
        );

        // Omitted optional fields default to None.
        let bare = r#"{"type":"principal_log_watch","request_id":1,"name":"helper"}"#;
        match RequestPacket::from_bytes(bare.as_bytes()).unwrap() {
            RequestPacket::PrincipalLogWatch {
                peer, since_cursor, ..
            } => {
                assert!(peer.is_none());
                assert!(since_cursor.is_none());
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn principal_access_roundtrips() {
        let set = r#"{"type":"principal_access_set","request_id":4,"name":"desk",
            "visitors":{"tools":["Read"],"read":["public/"],"ask_owner":true},
            "people":[{"address":"visitor:local:+15550100","rule":{"read":["orders/"]}}]}"#;
        match RequestPacket::from_bytes(set.as_bytes()).unwrap() {
            RequestPacket::PrincipalAccessSet {
                visitors,
                people,
                revision,
                ..
            } => {
                assert_eq!(revision, None, "older clients name none");
                assert!(visitors.ask_owner);
                assert_eq!(visitors.mcp, Vec::<String>::new());
                assert_eq!(people[0].rule.read, vec!["orders/"]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        let resp = ResponsePacket::PrincipalAccess {
            request_id: 4,
            name: "desk".into(),
            visitors: Default::default(),
            people: Vec::new(),
            known: vec![AccessKnown {
                address: "visitor:local:+15550100".into(),
                display_name: Some("Ada".into()),
            }],
            unshown: Vec::new(),
            servers: vec!["orders".into()],
            workspace: "/home/me/.peko/pekos/desk".into(),
            revision: Some("1f".into()),
            problem: None,
        };
        let raw = String::from_utf8(resp.to_bytes().unwrap()).unwrap();
        assert!(raw.contains(r#""type":"principal_access""#), "{raw}");
        assert!(raw.contains(r#""revision":"1f""#), "{raw}");
        assert!(!raw.contains("problem"), "{raw}");
        assert!(matches!(
            ResponsePacket::from_bytes(raw.as_bytes()).unwrap(),
            ResponsePacket::PrincipalAccess { .. }
        ));
    }

    #[test]
    fn principal_sent_watch_roundtrips() {
        let bare = r#"{"type":"principal_sent_watch","request_id":3,"name":"desk"}"#;
        match RequestPacket::from_bytes(bare.as_bytes()).unwrap() {
            RequestPacket::PrincipalSentWatch { name, since, .. } => {
                assert_eq!(name, "desk");
                assert_eq!(since, None);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        let resp = ResponsePacket::PrincipalSentAppended {
            request_id: 3,
            to: <peko_auth::ActorRef as std::str::FromStr>::from_str("visitor:local:+15550100")
                .unwrap(),
            channel: "dm_x".into(),
            message: PrincipalLogMessage::new(
                peko_auth::ActorRef::User("local".into()),
                "open 9-5",
                None,
            ),
        };
        let raw = String::from_utf8(resp.to_bytes().unwrap()).unwrap();
        assert!(
            raw.contains("\"type\":\"principal_sent_appended\""),
            "{raw}"
        );
        assert!(
            raw.contains(r#""to":{"kind":"visitor","id":"+15550100"}"#),
            "{raw}"
        );
        match ResponsePacket::from_bytes(raw.as_bytes()).unwrap() {
            ResponsePacket::PrincipalSentAppended { to, message, .. } => {
                assert_eq!(to.to_string(), "visitor:+15550100");
                assert_eq!(message.text, "open 9-5");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn test_principal_log_appended_response_roundtrip() {
        // One packet per chat message on the watch stream, carrying the
        // same `PrincipalLogMessage` shape the log command renders.
        let resp = ResponsePacket::PrincipalLogAppended {
            request_id: 5300,
            message: PrincipalLogMessage::new(
                peko_auth::ActorRef::User("alice".into()),
                "hi",
                None,
            ),
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalLogAppended {
                request_id,
                message,
            } => {
                assert_eq!(request_id, 5300);
                assert_eq!(message.text, "hi");
                assert_eq!(message.sender, peko_auth::ActorRef::User("alice".into()));
            }
            _ => panic!("Wrong variant"),
        }
        let raw = String::from_utf8(bytes).unwrap();
        assert!(
            raw.contains("\"type\":\"principal_log_appended\""),
            "wire tag missing: {raw}"
        );
    }

    #[test]
    fn test_principal_permissions_response_roundtrip() {
        let grant = peko_auth::ownership::PermissionGrant {
            subject: peko_auth::ActorRef::User("bob".into()),
            permission: peko_auth::ownership::Permission::Chat,
            granted_at: "2026-06-01T00:00:00Z".to_string(),
            granted_by: peko_auth::ActorRef::User("alice".into()),
        };
        let resp = ResponsePacket::PrincipalPermissions {
            request_id: 6001,
            permissions: vec![grant],
        };
        let bytes = resp.to_bytes().unwrap();
        let decoded = ResponsePacket::from_bytes(&bytes).unwrap();
        match decoded {
            ResponsePacket::PrincipalPermissions {
                request_id,
                permissions,
            } => {
                assert_eq!(request_id, 6001);
                assert_eq!(permissions.len(), 1);
                assert_eq!(
                    permissions[0].subject,
                    peko_auth::ActorRef::User("bob".into())
                );
            }
            _ => panic!("Wrong variant"),
        }
    }

    #[test]
    fn test_principal_request_ids() {
        let req_send = RequestPacket::PrincipalSend {
            request_id: 1,
            name: "p".to_string(),
            message: "m".to_string(),
            override_model: None,
            attachments: Vec::new(),
            send_as: None,
            answers: None,
            reply_to: None,
            about: None,
        };
        assert_eq!(req_send.request_id(), 1);

        let req_grant = RequestPacket::PrincipalGrantPermission {
            request_id: 2,
            name: "p".to_string(),
            subject: peko_auth::ActorRef::Public,
            permission: peko_auth::ownership::Permission::Chat,
        };
        assert_eq!(req_grant.request_id(), 2);

        let req_revoke = RequestPacket::PrincipalRevokePermission {
            request_id: 3,
            name: "p".to_string(),
            subject: peko_auth::ActorRef::Public,
            permission: peko_auth::ownership::Permission::Chat,
        };
        assert_eq!(req_revoke.request_id(), 3);
    }

    #[test]
    fn test_principal_response_ids_and_variant_names() {
        let resp_sent = ResponsePacket::PrincipalSent {
            request_id: 10,
            content: "c".to_string(),
        };
        assert_eq!(resp_sent.request_id(), 10);
        assert_eq!(resp_sent.variant_name(), "PrincipalSent");

        let resp_perms = ResponsePacket::PrincipalPermissions {
            request_id: 11,
            permissions: vec![],
        };
        assert_eq!(resp_perms.request_id(), 11);
        assert_eq!(resp_perms.variant_name(), "PrincipalPermissions");

        let resp_preview = ResponsePacket::PrincipalImportPreviewed {
            request_id: 12,
            name: "p".to_string(),
            version: "1.0.0".to_string(),
            did: "did:peko:local:p".to_string(),
            description: None,
            agents: vec![],
            inventory: crate::registry::packaging::ExecutableInventory::from_files(
                "did:peko:local:preview",
                &std::collections::HashMap::new(),
            ),
            manifest_checksum: "sha256:test".into(),
            validation_errors: vec![],
            validation_warnings: vec![],
        };
        assert_eq!(resp_preview.request_id(), 12);
        assert_eq!(resp_preview.variant_name(), "PrincipalImportPreviewed");
    }

    // ─── Interrupt means stop: Change 3 wire-shape tests ────────────
    //
    // The non-streaming `PrincipalSend` IPC variant is now internally
    // routed through the streaming machinery (see
    // `src/ipc/server.rs:run_principal_send` and the
    // `PrincipalSendResponseKind` enum). The only observable wire-level
    // difference is the success packet: one-shot emits
    // `PrincipalSent` (peko-desktop wire compat), streaming emits
    // `PrincipalSentDone`. These two tests lock down the wire shape
    // the redirect MUST preserve.

    /// The one-shot `PrincipalSent` response round-trips losslessly
    /// through the JSON wire format, with the `principal_sent` serde
    /// tag — the same shape peko-desktop's `usePrincipalSend` hook
    /// (`peko-desktop/src/hooks/usePrincipals.ts:82-88`) expects when
    /// the IPC client invokes the one-shot variant. The redirect
    /// must NOT change this packet's serde name.
    #[test]
    fn one_shot_principal_sent_preserves_wire_shape() {
        let resp = ResponsePacket::PrincipalSent {
            request_id: 42,
            content: "answer".to_string(),
        };
        let bytes = resp.to_bytes().expect("encode PrincipalSent");
        let decoded = ResponsePacket::from_bytes(&bytes).expect("decode PrincipalSent");
        match decoded {
            ResponsePacket::PrincipalSent {
                request_id,
                content,
            } => {
                assert_eq!(request_id, 42);
                assert_eq!(content, "answer");
            }
            other => panic!(
                "decoded as wrong variant: {:?} — the redirect must keep \
                 one-shot responses as PrincipalSent",
                other.variant_name()
            ),
        }

        // Verify the JSON serde tag is exactly `principal_sent` so
        // peko-desktop's type guards still match.
        let json = String::from_utf8(bytes).expect("utf-8");
        assert!(
            json.contains("\"type\":\"principal_sent\""),
            "PrincipalSent must serialize with type tag 'principal_sent', got: {json}"
        );
    }

    /// The streaming `PrincipalSentDone` response uses the
    /// `principal_sent_done` serde tag — distinct from the one-shot
    /// `principal_sent` tag. Both shapes must coexist on the wire
    /// (the redirect adds a *third* transport behavior: a one-shot
    /// request may now emit a streamed chunk sequence, but it ends
    /// with `PrincipalSent`, never `PrincipalSentDone`).
    #[test]
    fn streaming_principal_sent_done_distinct_from_one_shot() {
        let one_shot = ResponsePacket::PrincipalSent {
            request_id: 1,
            content: "x".to_string(),
        };
        let streaming = ResponsePacket::PrincipalSentDone {
            request_id: 1,
            content: "x".to_string(),
            options: Vec::new(),
            ask: None,
        };

        let one_shot_json = String::from_utf8(one_shot.to_bytes().unwrap()).unwrap();
        let streaming_json = String::from_utf8(streaming.to_bytes().unwrap()).unwrap();

        assert!(
            one_shot_json.contains("\"type\":\"principal_sent\""),
            "one-shot must use 'principal_sent' tag, got: {one_shot_json}"
        );
        assert!(
            streaming_json.contains("\"type\":\"principal_sent_done\""),
            "streaming must use 'principal_sent_done' tag, got: {streaming_json}"
        );
        // The two tags are distinct, confirming wire-compat.
        assert_ne!(
            one_shot_json, streaming_json,
            "PrincipalSent and PrincipalSentDone must have distinct wire shapes"
        );
    }

    /// The stream packets peko-desktop parses
    /// (`fixtures/desktop_stream_responses.json`) must keep their exact
    /// shape: each decodes as a `ResponsePacket` and re-encodes to the
    /// same JSON. A failure means the desktop's stream parsing breaks:
    /// update peko-desktop's `src-tauri/src/ipc/mod.rs` and this
    /// fixture together.
    #[test]
    fn desktop_stream_responses_keep_their_shape() {
        let fixture: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("fixtures/desktop_stream_responses.json"))
                .expect("fixture is a JSON array");
        assert!(!fixture.is_empty());
        for packet in fixture {
            let ty = packet["type"]
                .as_str()
                .expect("every packet names its type");
            let decoded: ResponsePacket = serde_json::from_value(packet.clone())
                .unwrap_or_else(|e| panic!("desktop-parsed `{ty}` no longer decodes: {e}"));
            assert_eq!(
                serde_json::to_value(&decoded).unwrap(),
                packet,
                "`{ty}` changed shape on the wire"
            );
        }
    }

    /// The requests peko-desktop sends (`fixtures/desktop_requests.json`)
    /// must keep decoding as the variant they name. A failure here
    /// means a runtime change breaks the desktop: update peko-desktop's
    /// `src-tauri/src/ipc/mod.rs` and this fixture together (its
    /// `scripts/check-ipc-contract.py` checks the desktop side).
    #[test]
    fn desktop_requests_decode() {
        let fixture: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("fixtures/desktop_requests.json"))
                .expect("fixture is a JSON array");
        assert!(!fixture.is_empty());
        for request in fixture {
            let ty = request["type"]
                .as_str()
                .expect("every request names its type");
            let bytes = serde_json::to_vec(&request).unwrap();
            let decoded = AuthenticatedRequest::from_bytes(&bytes)
                .unwrap_or_else(|e| panic!("desktop `{ty}` request no longer decodes: {e}"));
            let reencoded = serde_json::to_value(&decoded.packet).unwrap();
            assert_eq!(
                reencoded["type"], ty,
                "desktop `{ty}` decoded as another variant"
            );
        }
    }
}
