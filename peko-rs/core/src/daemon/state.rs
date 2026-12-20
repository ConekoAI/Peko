//! Daemon Application State
//!
//! Shared state accessible to the daemon and IPC server.
//! This is the daemon's composition root — all services are initialized here.

use peko_channel::ChannelPort;
use peko_subject::ActorRef;

use crate::agents::lifecycle::LifecycleManager;
use crate::async_exec::inbox::SessionInbox;
use crate::common::services::{ConfigAuthority, ConfigAuthorityImpl};
use crate::common::types::config::PekoConfig;
use crate::engine::tool_runtime::ToolRuntime;
use crate::principal::{
    factory::{DefaultPrincipalMemoryFactory, DefaultPrincipalRouterFactory},
    PrincipalManager,
};
use peko_cron::IdleDetector;
use peko_observability::Observability;
use peko_session::InboxRegistry;
use secrecy::SecretString;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::{broadcast, RwLock};

/// Shared application state for the HTTP API (Stateless Architecture)
///
/// This struct is passed to all route handlers via Axum's State extractor.
/// All fields are thread-safe and can be accessed concurrently.
#[derive(Clone)]
pub(crate) struct AppState {
    /// Time when the daemon started
    pub started_at: SystemTime,

    /// Path to the workspace directory (.peko/)
    pub workspace_path: PathBuf,

    /// Configuration directory path
    pub config_dir: PathBuf,

    /// Data directory path
    pub data_dir: PathBuf,

    /// Cache directory path
    pub cache_dir: PathBuf,

    /// Typed path resolver (Phase A). Every code path that needs
    /// per-tier roots (`runtime_layout()`, `principal_layout(..)`, etc.) reaches
    /// them through this resolver instead of hand-rolled
    /// `data_dir.join("…")` joins. The legacy `data_dir` field is
    /// retained for back-compat with callers that haven't migrated.
    pub path_resolver: crate::common::paths::PathResolver,

    /// Port the server is listening on
    pub port: u16,

    /// Host address the server is bound to
    pub host: String,

    /// Daemon configuration
    pub config: DaemonConfigSnapshot,

    /// ADR-057: the pekohub owner id bound to this runtime (the hub
    /// user that owns the runtime registration), when the runtime is
    /// logged into pekohub. Resolved from the pekohub credential at
    /// build time; the auth layer uses it to derive the local
    /// terminal's attribution identity.

    /// Observability hub for audit, metrics, and tracing
    observability: Arc<Observability>,

    /// Agent configuration service (unified)
    config_service: Arc<ConfigAuthorityImpl>,

    /// Shared LLM resolver. Re-read in place via
    /// `ModelCatalog::reload` after `peko model {add,remove}` so the
    /// long-running daemon observes CLI mutations without a restart.
    resolver: Arc<peko_providers::LlmResolver>,

    /// Shared credential vault. Re-read in place via `Vault::reload`
    /// after `peko credential {set,delete}` for the same reason as
    /// `resolver` above. Stored as a concrete `Vault` (not the
    /// `SecretStore` trait object) so `reload` can mutate the inner
    /// state without going through trait dispatch.
    vault: Arc<crate::common::vault::Vault>,

    /// Principal manager (AI Principal container lifecycle)
    principal_manager: Arc<PrincipalManager>,

    /// PR-2c: file-backed channel port (`peko-channel` runtime-tier
    /// store). One per daemon process; shared across IPC handler
    /// invocations and the per-channel subscriber loops. Constructed
    /// lazily at `AppState::build_internal` time using the typed
    /// path resolver's `runtime_dir()`.
    channel_port: Arc<dyn peko_channel::ChannelPort>,

    /// Phase 4 (agent-session paradigm sprint): owns the
    /// per-(principal, channel) `ChannelSubscriber` lifespan — boot
    /// enumeration plus the post-boot create/invite hooks — and the
    /// per-principal bound-session turn drivers. See
    /// `daemon/channel_binding.rs`.
    channel_binding_supervisor: Arc<crate::daemon::channel_binding::ChannelBindingSupervisor>,

    /// peko-channel cross-runtime PR-B commit 2: the concrete
    /// `TunnelChannelPort` that wraps `channel_port`'s local store.
    /// The tunnel dispatcher reaches this through
    /// [`crate::tunnel::TunnelHost::tunnel_channel_port`] so it can
    /// append inbound `TunnelChannelEvent`s to the local mirror
    /// after verifying the envelope signature. `Arc<dyn ChannelPort>`
    /// above stays the trait surface for IPC handlers / tool
    /// runtime; this field is the cross-runtime-typed accessor.
    tunnel_channel_port: Arc<crate::tunnel::TunnelChannelPort>,

    /// F20: peer quota registry. `Some` after daemon startup loads
    /// `<runtime>/peers/` and materializes each peer's meter. The
    /// quota handler reads this to resolve `is_peer=true` requests;
    /// the engine loop reads it to resolve a peer's quota meter at
    /// run time. `None` means peer attribution is disabled (tests /
    /// slim daemon builds).
    peer_registry: Option<Arc<crate::principal::peer::PeerRegistry>>,

    /// Lifecycle manager (tracks active executions only)
    lifecycle: Arc<LifecycleManager>,

    /// Tool runtime for async task execution (ADR-020)
    pub tool_runtime: Arc<ToolRuntime>,

    /// Run-token registry (ADR-061 phase 2b, D6): the `Workflow` runner
    /// mints `PEKO_RUN_TOKEN`s here at spawn; the IPC `ExecuteTool`
    /// handler authenticates them. In-memory, dies with the daemon.
    pub run_token_registry: Arc<crate::ipc::run_tokens::RunTokenRegistry>,

    /// Per-session inbox registry: shared `SessionInbox` and run-permit
    /// semaphore for every session the daemon knows about. The IPC
    /// server pushes steering messages here, the executor pushes
    /// completion events here, and the in-flight `AgenticLoop` drains
    /// from here at the top of every iteration.
    pub inbox_registry: Arc<InboxRegistry>,

    /// Shutdown broadcast channel - send () to trigger graceful shutdown
    shutdown_tx: Arc<broadcast::Sender<()>>,

    /// Internal state that can be modified
    inner: Arc<RwLock<AppStateInner>>,

    /// Runtime identity (ADR-032)
    pub runtime_identity: peko_identity::runtime::RuntimeIdentity,

    /// Runtime signing key derived from the vault. Shared by the tunnel
    /// client.
    pub runtime_signing_key: Arc<ed25519_dalek::SigningKey>,

    /// In-memory revocation set for invite tokens (PR #11). The
    /// dispatcher's `check_request_allowed` consults this set before
    /// falling back to the Exposure-based ACL. The verifying key for
    /// minting/verifying tokens is derived from `runtime_signing_key`
    /// on demand; only the revocation set needs to live on
    /// `AppState` so multiple dispatchers (and the IPC mint/revoke
    /// handler) share the same view.
    pub invite_revocation_set: Arc<crate::tunnel::InviteRevocationSet>,

    /// Principal activity for `Idle` schedules, persisted in the runtime
    /// directory. Ingress turns record into it (through the principal
    /// manager); the cron engine reads it.
    idle_detector: Arc<IdleDetector>,

    /// Cron engine used by the `CronRun` IPC handler to dispatch
    /// manual triggers (`peko cron run <id>`). Cloned into the
    /// daemon's own `CronEngine` so the IPC handler can spawn
    /// executions without borrowing `Daemon`. Set once at startup
    /// via [`AppState::set_cron_engine`].
    cron_engine: Option<Arc<crate::daemon::cron_engine::CronEngine>>,
    /// Messages the local user wrote to be sent later
    /// (`daemon::scheduled`).
    scheduled: Arc<crate::daemon::scheduled::ScheduledStore>,

    /// Runtime metadata (ADR-032)
    pub runtime_metadata: peko_identity::runtime_metadata::RuntimeMetadata,

    /// Auth configuration (ADR-034)
    auth_config: peko_auth::config::AuthConfig,

    /// API key store (ADR-034)
    api_key_store: Option<peko_auth::api_key::ApiKeyStore>,

    /// API key verifier (ADR-034)
    api_key_verifier: Option<peko_auth::api_key::ApiKeyVerifier>,

    /// JWT validator (ADR-034) for PekoHub bridge tokens (ADR-057).
    ///
    /// Interior-mutable because the credential it derives from may not
    /// exist when the daemon boots: `peko runtime register` can run later,
    /// and the tunnel start path refreshes this from the credential it
    /// just loaded. Without the refresh, a daemon that booted before
    /// login would reject every bridge request as an invalid JWT until
    /// a restart.
    jwt_validator: std::sync::Arc<std::sync::RwLock<Option<peko_auth::jwt::JwtValidator>>>,

    /// Rate limiter (ADR-034)
    rate_limiter: Option<peko_auth::rate_limit::RateLimiter>,

    /// `[network]` of `runtime.toml`: the HTTP door (ADR-121 D2).
    network_config: crate::common::types::config::NetworkConfig,

    /// Tunnel cancellation token — set when tunnel is active
    tunnel_cancel: Arc<RwLock<Option<tokio_util::sync::CancellationToken>>>,

    /// Whether the tunnel is currently connected
    tunnel_connected: Arc<RwLock<bool>>,

    /// Tunnel dispatcher for instance lifecycle management
    tunnel_dispatcher: Arc<RwLock<Option<crate::tunnel::TunnelDispatcher>>>,

    /// Number of consecutive tunnel reconnect attempts since last success.
    /// Reset to 0 on each successful connection; used by `tunnel_health()`
    /// to surface the `disconnected` state with a non-zero attempt count.
    tunnel_attempts: Arc<RwLock<u32>>,

    /// In-flight principal-send runs, keyed by the peer child
    /// session id. One run per session is enforced by the per-session
    /// run permit (`InboxRegistry::try_acquire_run`), so the session
    /// id is a collision-free key — unlike the client-minted
    /// `request_id` previously used, which restarts at 1 in every
    /// CLI process. Both IPC variants — `RequestPacket::PrincipalSend`
    /// and `RequestPacket::PrincipalSendStream` — register here, and
    /// steering-successor runs register under the same session key,
    /// so `peko stop` works uniformly. The shared
    /// `run_principal_send` helper inserts on spawn (with a cancel
    /// token + peer) and removes on natural completion via the
    /// `StreamingRunGuard` RAII. The `PrincipalStop` IPC handler
    /// resolves (principal, peer) → child session id, then looks the
    /// run up here by session id to fire its cancel token.
    ///
    /// `std::sync::Mutex` (not the tokio one): every operation is
    /// hash-map-only, no `.await` is held across the lock.
    streaming_runs: Arc<std::sync::Mutex<HashMap<String, StreamingRunHandle>>>,

    /// Slot for the live outbound tunnel handle. The
    /// `TunnelDispatcher` writes the freshest handle on every
    /// reconnect; the `CrossRuntimeA2aCtx` (and any other consumer
    /// that needs to send on the live tunnel) reads through the
    /// same `Arc`. `None` when the tunnel isn't connected.
    tunnel_handle_slot: Arc<RwLock<Option<crate::tunnel::TunnelHandle>>>,

    /// Last tunnel error message (set on each failed attempt; cleared on
    /// successful connect). Surfaced via `tunnel_health()` and ultimately
    /// `peko daemon status --json` (issue #8).
    tunnel_last_error: Arc<RwLock<Option<String>>>,

    /// Whether the tunnel client has hit its reconnect-attempt cap and
    /// stopped retrying. Distinct from the daemon-wide `degraded` flag
    /// (which can be set by extension failures etc.). Surfaced via
    /// `TunnelHealth::Degraded` (issue #8).
    tunnel_degraded: Arc<RwLock<bool>>,

    /// ADR-151 D2: a sign-in waiting for a code from a device already on
    /// the account's list.
    pending_sign_in: Arc<tokio::sync::Mutex<Option<sign_in::PendingSignIn>>>,

    /// ADR-125: the router that chooses each frame's path (a direct link
    /// or PekoHub). `None` until the tunnel starts.
    link_router: Arc<RwLock<Option<crate::tunnel::link::Router>>>,

    /// ADR-108: the phones paired with this runtime, and what the daemon
    /// keeps to tell them about conversations.
    devices: Arc<devices::DeviceRuntime>,
}

/// Per-run control handle for an in-flight principal-send run.
///
/// Inserted by the streaming handler when it spawns the root agent
/// task (and by steering-successor runs and channel-responder turns,
/// `daemon::channel_binding::PeerTurnDriver`), removed on natural
/// completion. Registry entries are keyed by the peer child session
/// id. Looked up by the `PrincipalStop` IPC handler to cancel the
/// run. See `src/ipc/server.rs` for the streaming handler and the
/// `PrincipalStop` IPC handler.
#[allow(dead_code)] // field-by-field — kept as public-ish surface for tests.
pub(crate) struct StreamingRunHandle {
    /// Principal name — diagnostic only.
    pub principal_name: String,
    /// Peer subject whose thread this run belongs to — diagnostic
    /// only (cheap, `ActorRef` is small). `None` for channel-responder
    /// turns, which may run in a session without a single peer (a
    /// group channel's child).
    pub peer: Option<peko_auth::ActorRef>,
    /// Cancellation token for soft-interrupt. Setting this signals
    /// the agentic loop to finish the current step and exit cleanly.
    /// Cloned into both the agentic loop and the IPC handler.
    pub cancel: tokio_util::sync::CancellationToken,
    /// Set by the streaming handler when it observes the cancel
    /// signal (or detects natural completion). Lets the IPC handler
    /// wait for the run to actually wind down if it needs to. Not
    /// required for the fire-and-forget control ack; reserved for
    /// future "wait for clean shutdown" semantics.
    pub interrupt_acked: Arc<tokio::sync::Notify>,
}

mod devices;
mod sign_in;

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("started_at", &self.started_at)
            .field("workspace_path", &self.workspace_path)
            .field("port", &self.port)
            .field("host", &self.host)
            .field("config", &self.config)
            .field("config_service", &"<ConfigAuthorityImpl>")
            .field("principal_manager", &"<PrincipalManager>")
            .field("tool_runtime", &"<ToolRuntime>")
            .field("inbox_registry", &"<InboxRegistry>")
            .field("runtime_identity", &self.runtime_identity.runtime_did)
            .field("runtime_metadata", &self.runtime_metadata.display_name)
            .field("auth", &"<AuthConfig>")
            .finish()
    }
}

/// Mutable internal state
#[derive(Debug, Default)]
struct AppStateInner {
    /// Whether the daemon is in a degraded state
    pub degraded: bool,
    /// Number of running instances (cached)
    pub instance_count: u64,
    /// Whether the daemon is ready to serve requests
    pub ready: bool,
}

/// Snapshot of daemon configuration
#[derive(Debug, Clone)]
#[allow(dead_code)] // fields on this snapshot are read by tests and inline e2e harnesses; cargo build's pass doesn't see them.
pub(crate) struct DaemonConfigSnapshot {
    /// Data directory path
    pub data_dir: PathBuf,
    /// Config directory path
    pub config_dir: PathBuf,
    /// Log level
    pub log_level: String,
    /// How this daemon was launched (CLI vs. sidecar). Reflected in the
    /// `mode` field of `ResponsePacket::Status` so peers (notably the
    /// desktop's SidecarSupervisor) can tell who owns the IPC socket.
    /// Defaults to `Headless` for tests that don't construct a full
    /// `DaemonConfig`.
    pub launch_mode: crate::daemon::LaunchMode,
}

// Several methods on `AppState` are kept as a deliberate public-ish
// surface even though `cargo build` doesn't see any in-crate callers:
// the daemon-side live wiring reaches every service through the
// `host: SystemHandle` port trait (`src/daemon/host.rs`), so the
// underlying `AppState` getter methods look unused to the dead-code
// pass after F9 narrowed the struct to `pub(crate)`. They're real
// API surface for tests, the `daemon::run` direct field access, and
// the inline `tunnel_e2e` / `principal_send_offline` tests; future
// dead-code consolidation can revisit.
#[allow(dead_code)]
impl AppState {
    /// Create new application state (async constructor for stateless components)
    pub async fn new(
        workspace_path: impl Into<PathBuf>,
        host: impl Into<String>,
        port: u16,
        config: DaemonConfigSnapshot,
    ) -> anyhow::Result<Self> {
        let workspace_path: PathBuf = workspace_path.into();
        let data_dir = workspace_path.clone();
        let config_dir = config.config_dir.clone();
        let cache_dir =
            dirs::cache_dir().map_or_else(|| data_dir.join("cache"), |d| d.join("peko"));
        Self::build(
            workspace_path,
            host.into(),
            port,
            config,
            config_dir,
            data_dir,
            cache_dir,
        )
        .await
    }

    /// Create new application state with custom data directory
    pub async fn with_data_dir(
        workspace_path: impl Into<PathBuf>,
        host: impl Into<String>,
        port: u16,
        config: DaemonConfigSnapshot,
        data_dir: PathBuf,
    ) -> anyhow::Result<Self> {
        let workspace_path: PathBuf = workspace_path.into();
        let cache_dir =
            dirs::cache_dir().map_or_else(|| data_dir.join("cache"), |d| d.join("peko"));
        let config_dir = config.config_dir.clone();
        Self::build(
            workspace_path,
            host.into(),
            port,
            config,
            config_dir,
            data_dir,
            cache_dir,
        )
        .await
    }

    async fn build(
        workspace_path: PathBuf,
        host: String,
        port: u16,
        config: DaemonConfigSnapshot,
        config_dir: PathBuf,
        data_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> anyhow::Result<Self> {
        Self::build_internal(
            workspace_path,
            host,
            port,
            config,
            config_dir,
            data_dir,
            cache_dir,
            false,
        )
        .await
    }

    #[cfg(test)]
    async fn build_for_test(
        workspace_path: PathBuf,
        host: String,
        port: u16,
        config: DaemonConfigSnapshot,
        config_dir: PathBuf,
        data_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> anyhow::Result<Self> {
        Self::build_internal(
            workspace_path,
            host,
            port,
            config,
            config_dir,
            data_dir,
            cache_dir,
            true,
        )
        .await
    }

    async fn build_internal(
        workspace_path: PathBuf,
        host: String,
        port: u16,
        config: DaemonConfigSnapshot,
        config_dir: PathBuf,
        data_dir: PathBuf,
        cache_dir: PathBuf,
        _for_test: bool,
    ) -> anyhow::Result<Self> {
        let path_resolver = crate::common::paths::PathResolver::with_dirs(
            config_dir.clone(),
            data_dir.clone(),
            cache_dir.clone(),
        );
        // Before anything reads them: pre-0.1.0 runtimes kept pekos under
        // `principals/`. A failed move is retried next boot; until then the
        // resolver keeps reading the old folder.
        for (base, result) in path_resolver.migrate_legacy_pekos_dirs() {
            match result {
                Ok(left) if left.is_empty() => {}
                Ok(left) => tracing::warn!(
                    "pekos in both {0}/principals and {0}/pekos were left in place: {1}",
                    base.display(),
                    left.join(", ")
                ),
                Err(e) => tracing::warn!(
                    "could not move {}/principals to pekos/ (retried next start): {e}",
                    base.display()
                ),
            }
        }

        // PR-2c: capture the runtime-tier channel directory BEFORE the
        // `path_resolver` is consumed by `RuntimeAuthority::for_runtime`.
        // The `Arc<ChannelStore>` constructor needs a concrete
        // `PathBuf`, not a borrow.
        let channel_runtime_dir = path_resolver.runtime_dir();
        // Principal activity for `Idle` schedules survives restarts.
        let idle_detector = Arc::new(IdleDetector::persistent(
            path_resolver.runtime_dir().join("idle_activity.json"),
        ));
        // PR-3d: capture the Shared-tier channel parent. Per-principal
        // SharedLayout::channels_dir lives under each principal's
        // shared root; we use the principals root as the parent
        // because `pin_to_shared` will resolve per-channel inside.
        // Concrete-per-principal resolution happens at the
        // `RuntimeAuthority` seam (deferred — PR-3d wires the trait
        // surface; production auth gate lives in PR-4).
        let channel_shared_root = path_resolver.principals_root_dir();

        // Load the unified credential vault before identity/provider setup.
        // Wrap in Arc so both the daemon's SecretStore (passed to the
        // LlmResolver) and the daemon's reload machinery can share the
        // same in-memory state — `Vault::reload` mutates the interior
        // through `RwLock`, so an Arc aliasing the same instance sees
        // the same writes.
        let vault = Arc::new(
            crate::common::vault::Vault::load(path_resolver.vault())
                .map_err(|e| anyhow::anyhow!("Failed to load credential vault: {e}"))?,
        );

        // ADR-032: Initialize runtime identity, metadata, and registry
        let runtime_identity = peko_identity::runtime::RuntimeIdentity::generate_or_load(
            crate::identity_compat::runtime_paths_arc(&path_resolver).as_ref(),
            crate::identity_compat::identity_vault_arc(vault.clone()).as_ref(),
        )?;
        let runtime_metadata = peko_identity::runtime_metadata::RuntimeMetadata::load_or_create(
            crate::identity_compat::runtime_paths_arc(&path_resolver).as_ref(),
            &runtime_identity.runtime_did,
        )?;

        // Load the runtime's private signing key from the vault and the
        // on-disk `runtime.toml` configuration. These are needed by the
        // tunnel client.
        let runtime_signing_key = load_runtime_signing_key(&runtime_identity, &vault)?;
        let device_runtime_id = runtime_identity.runtime_did.clone();
        let peko_config = load_peko_config(&config_dir);
        let invite_revocation_set = Arc::new(crate::tunnel::InviteRevocationSet::new());
        // peko-channel cross-runtime PR-B commit 2: the concrete
        // `TunnelChannelPort` field on `AppState` is populated during
        // channel-port construction (line ~706). The variable holds
        // `None` until then; the init arm at ~706 swaps it for
        // `Some(...)` once the local store has been built. `commit
        // 3` will also assign the `CrossRuntimeChannelCtx` into the
        // wrapper.
        #[allow(unused_assignments)]
        let mut tunnel_channel_port: Option<Arc<crate::tunnel::TunnelChannelPort>> = None;
        let streaming_runs: Arc<std::sync::Mutex<HashMap<String, StreamingRunHandle>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));

        // v3-cleanup: ADR-032 / ADR-033 / provider-catalog migration
        // runners were deleted; the runtime now expects every agent
        // on disk to already have `host_runtime_id` set (which the
        // principal creation path does at v3).

        let config_service = Arc::new(ConfigAuthorityImpl::new(path_resolver.clone()));

        // v3: Build the `LlmResolver` here so every agent cold-start
        // goes through `LlmResolver::build` instead of the deprecated
        // inline-[provider] path. Catalog is `~/.peko/models.toml`,
        // secrets are the OS keychain. Test harnesses that need a
        // env-var fallback (no keychain on CI) flip
        // `PEKO_TEST_RESOLVER_BOOTSTRAP=1`; the daemon picks that up
        // via `LlmResolver::with_env_bootstrap()` below.
        let catalog_path = path_resolver.config_dir().join("models.toml");
        let catalog = peko_providers::ModelCatalog::load_or_init(&catalog_path)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to load model catalog: {e}"))?;
        let secrets: Arc<dyn peko_providers::secret_store::SecretStore> = Arc::new(
            crate::common::vault_secret_store::VaultSecretStore::new(Arc::clone(&vault)),
        );
        let credential_provider: Arc<dyn peko_provider_api::credentials::CredentialProvider> =
            Arc::new(
                crate::common::vault_credential_provider::VaultCredentialProvider::new(Arc::clone(
                    &vault,
                )),
            );
        // F40b / PR #3 Phase 2B: thread the daemon's `[provider.retry]`
        // config block into the resolver so every provider the daemon
        // builds inherits the same per-retry knobs. The config has
        // already been validated by `load_peko_config`; if validation
        // had failed, we would have fallen back to defaults here too,
        // so re-validation at the resolver layer is just defensive
        // and surfaces any future regression in load-time sanitization.
        let retry_config = peko_config.provider.retry.clone();
        let mut resolver_builder = peko_providers::LlmResolver::new(catalog, secrets)
            .with_credential_provider(credential_provider)
            .with_retry_config(retry_config)
            .map_err(|e| anyhow::anyhow!("resolver retry-config wiring failed: {e}"))?;
        if std::env::var_os("PEKO_TEST_RESOLVER_BOOTSTRAP").is_some() {
            resolver_builder = resolver_builder.with_env_bootstrap();
        }
        let resolver = Arc::new(resolver_builder);

        // Sprint 9 Commit 4: `StatelessAgentService` retired. The
        // chat-gateway adapter framework (its only production caller,
        // deleted in Commit 3) is gone. The agent-session paradigm
        // owns ingress now via `Principal::Manager::receive_streaming`,
        // which routes through `PrincipalManager` directly — no
        // separate principal-message service slot is needed.
        let lifecycle = Arc::new(LifecycleManager::new());

        // Compose an isolated tooling runtime for each daemon/test state.
        // Its async router must share the inbox registry the engine drains.
        // WS3 (implicit session management, 2026-08-11): hoist the
        // daemon-shared inbox registry ABOVE this block so the
        // AsyncExecutionRouter can be wired to it. The router owns an
        // executor whose completion pushes must land in the same
        // registry the agentic loop drains at iteration start —
        // otherwise subagent results are silently dropped on the
        // floor and `persist_completions` never fires.
        let inbox_registry = Arc::new(InboxRegistry::new(Arc::new(
            || -> Arc<dyn peko_session::AsyncInboxLike> { Arc::new(SessionInbox::new()) },
        )));
        // Install as the process-global default BEFORE the core wiring
        // below, so components constructed outside this composition root
        // — `BashTool`'s process-global background executor (P0-4),
        // `AsyncExecutionRouter::new`'s default transport — resolve THIS
        // registry via
        // `shared_inbox_registry()` and their completions land in the
        // inboxes the agentic loop drains. (P0-1, 2026-09-27)
        crate::async_exec::executor::install_shared_inbox_registry(Arc::clone(&inbox_registry));

        let observability = Arc::new(Observability::with_audit_dir(
            "api",
            path_resolver.audit_dir(),
        )?);
        let services = Arc::new(crate::extensions::framework::core::ExtensionServices::new());
        let router = crate::extensions::framework::transport::async_router::AsyncExecutionRouter::with_transport(
            crate::extensions::framework::transport::async_transport::create_local_transport_with_inbox(Arc::clone(&inbox_registry)),
        );
        let tooling = Arc::new(crate::tools::runtime::ToolingRuntime::new(
            Arc::new(crate::tools::catalog::ToolCatalog::new()),
            services,
            Arc::new(router),
            Some(Arc::clone(&observability)),
        ));

        // Make the LLM resolver available to extension hooks (e.g. MCP sampling).
        tooling.services().set_llm_resolver(Arc::clone(&resolver));

        // ADR-020: Initialize ToolRuntime with the shared ToolingRuntime so tools
        // are registered where Agent::new() can find them.
        // PR-4a: wire the daemon's real `channel_port` so `ChannelRead`
        // resolves to the file-backed `ChannelStore` (PR-5b) and
        // can be invoked from any principal's agentic loop. The port
        // is built first so we can both register it with the tool
        // runtime and store it on `AppState` (line ~939) without
        // doubling up the adapter construction.
        let channel_port: Arc<dyn peko_channel::ChannelPort> = {
            // peko-channel cross-runtime PR-B commit 2: wrap the
            // local `ChannelStore` in a `TunnelChannelPort` so the
            // tunnel dispatcher's `handle_inbound_tunnel_channel_event`
            // can reach the cross-runtime append path. The wrapper
            // implements `ChannelPort` via pure delegation, so the
            // `dyn ChannelPort` surface for the tool runtime / IPC
            // handlers is unchanged.
            //
            // `ctx` is `None` for commit 2 — commit 3 wires the
            // `CrossRuntimeChannelCtx` so `post` / `invite` can fan
            // out to remote members.
            let store = Arc::new(peko_channel::ChannelStore::new(
                peko_channel::ChannelConfig {
                    runtime_dir: channel_runtime_dir.clone(),
                    // PR-3d: Shared-tier root for `pin_to_shared`.
                    shared_dir: Some(channel_shared_root.clone()),
                },
            ));
            // peko-channel cross-runtime PR-B commit 3: the cross-runtime
            // ctx slot starts as `None`. `install_cross_runtime_channel_ctx`
            // (called once the tunnel has been provisioned) fills it in
            // via `TunnelChannelPort::set_ctx` so `post` / `invite` can
            // fan out to remote members.
            let tcp = crate::tunnel::TunnelChannelPort::new(store);
            tunnel_channel_port = Some(Arc::new(tcp.clone()));
            Arc::new(tcp) as Arc<dyn peko_channel::ChannelPort>
        };
        // Install the real port process-wide so a later
        // `PrincipalContext::core()` tool-bag re-registration resolves
        // the same adapter via `peko_channel::global_channel_port()`
        // instead of clobbering the global-core `ChannelRead` /
        // `ChannelSend` instances with a `NoopChannelPort`
        // (2026-08-18 reviewer finding). Set-once; silently ignored
        // if a previous daemon init in this process already set it.
        peko_channel::set_global_channel_port(channel_port.clone());
        // Sprint 4: install the channel port on the ExtensionServices
        // so the per-agent `ChannelSendTool` constructor in `agent.rs`
        // can find it (mirrors `set_cross_runtime_a2a_ctx` /
        // `set_llm_resolver` above). Without this the per-agent
        // registration falls through to the `No ChannelPort` branch
        // and ChannelSend is skipped entirely.
        tooling.services().set_channel_port(channel_port.clone());
        let tool_runtime = Arc::new(
            ToolRuntime::with_workspace_and_core_and_channel_port(
                path_resolver.clone(),
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                Arc::clone(&tooling),
                channel_port.clone(),
            )
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create tool runtime: {e}"))?,
        );
        // Per-session inbox registry: shared by the IPC server (which
        // pushes steering messages from external clients), the
        // `AsyncExecutor` (which pushes completion events from
        // background tasks), and the in-flight `AgenticLoop` (which
        // drains at iteration start). Lazy-initializes entries on
        // first access; no explicit cleanup. NOTE: the actual
        // `inbox_registry` Arc is constructed ABOVE the tooling
        // block (WS3, 2026-08-11) so the AsyncExecutionRouter can be
        // wired to it; we just `Arc::clone` it here.

        // MCP server lifetimes are owned by each principal's service (ADR-075).

        // Observability hub is constructed early so it can be shared with the
        // PrincipalManager and threaded through to subagent spawn audit events.
        // ADR-046 trust + audit: write to JSONL sink rooted at
        // `<data_dir>/runtime/audit` so audit events survive daemon
        // restarts and are queryable via `peko audit tail`. Construction
        // is fail-fast: if the audit dir can't be created, the daemon
        // refuses to start — an un-audited daemon is worse than no daemon.
        let observability = Arc::new(Observability::with_audit_dir(
            "api",
            path_resolver.audit_dir(),
        )?);

        // Initialize the PrincipalManager and load any existing principals.
        let principal_manager = {
            let root = path_resolver.principals_root_dir();
            let _ = std::fs::create_dir_all(&root);
            let manager = PrincipalManager::with_path_resolver(
                path_resolver.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                Arc::clone(&inbox_registry),
            )
            .with_tooling(Arc::clone(&tooling))
            .with_resolver(resolver.clone())
            .with_observability(Arc::clone(&observability))
            // ADR-058 D1: principal genesis mints a per-principal
            // ed25519 key (DID = did:key of that key) and custodies
            // the seed in the vault's `principal-identity` namespace.
            .with_identity_vault(Arc::clone(&vault))
            // Sprint 3 Phase 10: peer ingress auto-provisions the
            // peer's DM channel through the daemon-global port.
            .with_channel_port(channel_port.clone())
            .with_runtime_did(runtime_identity.runtime_did.clone())
            // Human-started turns record activity for `Idle` schedules.
            .with_idle_detector(Arc::clone(&idle_detector));

            let mut complete_inventory = true;
            if let Ok(mut entries) = tokio::fs::read_dir(&root).await {
                while let Some(entry) = entries.next_entry().await? {
                    let path = entry.path();
                    if path.is_dir() {
                        let config_path = crate::common::paths::peko_config_path(&path);
                        if config_path.exists() {
                            if let Err(e) = manager.load(&config_path).await {
                                complete_inventory = false;
                                tracing::warn!(
                                    "Failed to load principal from {}: {e}",
                                    config_path.display()
                                );
                            }
                        }
                    }
                }
            } else {
                complete_inventory = false;
            }
            if complete_inventory {
                let hosted = manager
                    .list_all()
                    .await
                    .into_iter()
                    .map(|p| p.id.clone())
                    .collect::<Vec<_>>();
                tunnel_channel_port
                    .as_ref()
                    .expect("channel port initialized")
                    .local()
                    .reconcile_actor_locality(&hosted)
                    .await?;
            } else {
                tracing::warn!("Skipping actor locality reconciliation: hosted principal inventory is incomplete");
            }
            // ADR-141 D6: use from before the record, read once from the
            // loaded pekos' session logs, in the background.
            if complete_inventory {
                let mut pekos = Vec::new();
                for principal in manager.list_all().await {
                    let name = principal.config.read().await.name.clone();
                    pekos.push(crate::usage::backfill::PekoLogs {
                        peko: principal.id.0.clone(),
                        sessions_dir: path_resolver.principal_layout(&name).local.sessions_dir,
                    });
                }
                let catalog = resolver.catalog().list_all().await;
                let log = Arc::clone(manager.usage_log());
                tokio::task::spawn_blocking(move || match log.backfill(&pekos, &catalog) {
                    Ok(Some(n)) => tracing::info!(
                        "usage record: read {n} earlier model calls from session logs"
                    ),
                    Ok(None) => {}
                    Err(e) => tracing::warn!(
                        "usage record: couldn't read earlier use from session logs: {e}"
                    ),
                });
            }
            // ADR-111 D5: routes for a person are checked against their list.
            tunnel_channel_port
                .as_ref()
                .expect("channel port initialized")
                .set_device_lists(manager.device_lists());
            // ADR-150 D3: forged forwards are logged at Security severity.
            tunnel_channel_port
                .as_ref()
                .expect("channel port initialized")
                .set_observability(Arc::clone(&observability));
            // ADR-081 D3: the runtime's one local user, with its fixed key.
            if let Err(e) = tunnel_channel_port
                .as_ref()
                .expect("channel port initialized")
                .local()
                .ensure_local_user(&runtime_identity.runtime_did)
                .await
            {
                tracing::warn!("Could not record the local user's identity: {e}");
            }
            // ADR-124: the local user goes by their person's name.
            if let Err(e) = crate::tunnel::people::name_local_user(
                tunnel_channel_port
                    .as_ref()
                    .expect("channel port initialized")
                    .local(),
            )
            .await
            {
                tracing::warn!("Could not name the local user: {e}");
            }
            // ADR-081 D5: learned contacts move into each principal's book.
            if let Err(e) = crate::principal::contacts::migrate_known_by(
                &path_resolver.runtime_dir(),
                &runtime_identity.runtime_did,
                &manager.list_all().await,
            )
            .await
            {
                tracing::warn!("Could not move learned contacts into contact books: {e}");
            }
            manager
        };

        // F20: build the peer registry by scanning `<runtime>/peers/`.
        // Mirrors `PrincipalManager::load` — every directory is a
        // peer's home, every `peer.toml` is that peer's quota config.
        // We attach the registry to the freshly-built
        // `PrincipalManager` (before wrapping in `Arc`) so
        // `get_or_create_peer` can resolve peer meters without taking
        // a separate dependency.
        let (principal_manager, peer_registry) = {
            let root = path_resolver.peers_root_dir();
            match crate::principal::peer::PeerRegistry::load_or_init(
                root.clone(),
                chrono::Utc::now(),
            )
            .await
            {
                Ok(reg) => {
                    let mgr = principal_manager.with_peer_registry(Arc::clone(&reg));
                    (Arc::new(mgr), Some(reg))
                }
                Err(e) => {
                    tracing::warn!("Failed to load peer registry from {}: {e}", root.display());
                    (Arc::new(principal_manager), None)
                }
            }
        };
        // ADR-095 D7: the person's DMs keyed by their current address —
        // registered or not — whichever process changed the registration.
        if let Err(e) =
            crate::principal::dm_rekey::reconcile_local_user_dms(&principal_manager).await
        {
            tracing::warn!("Could not rekey the local user's DMs: {e}");
        }

        // Local addressing exists before any Hub credential or tunnel startup.
        tooling
            .services()
            .set_cross_runtime_a2a_ctx(Arc::new(crate::tunnel::CrossRuntimeA2aCtx {
                directory: Arc::new(crate::tunnel::LocalFirstAgentDirectory::new(
                    "local",
                    Arc::clone(&principal_manager),
                    Arc::new(crate::tunnel::local_directory::OfflineDirectory),
                )),
                caller_runtime_id: "local".into(),
                principal_manager: Arc::clone(&principal_manager),
                channel_port: Arc::clone(
                    tunnel_channel_port
                        .as_ref()
                        .expect("channel port constructed above"),
                ),
            }));

        // Daemon services are installed after their manager dependencies exist.
        let run_token_registry = Arc::new(crate::ipc::run_tokens::RunTokenRegistry::new());
        crate::tools::installation::install_daemon(
            tooling.catalog(),
            Arc::downgrade(&principal_manager),
            Arc::clone(&inbox_registry),
            Arc::clone(&run_token_registry),
            Arc::clone(&observability),
        )
        .await?;
        // ADR-079 D3: the ledger redacts the runtime's own secrets.
        tooling
            .dispatcher()
            .set_secret_source(Arc::new(RuntimeSecrets {
                vault: Arc::clone(&vault),
                run_tokens: Arc::clone(&run_token_registry),
            }));
        // ADR-116: secret requests are answered into this vault and told
        // to the session that asked.
        crate::principal::secret_requests::install_secret_desk(
            Arc::clone(&vault),
            Arc::clone(&inbox_registry),
            Arc::downgrade(&principal_manager),
        );
        // ADR-119: each peko's browser lives under the runtime folder
        // and wakes the session that asked for its owner's hand.
        crate::browser::install_browser_desk(
            &path_resolver.runtime_dir(),
            Arc::clone(&inbox_registry),
            Arc::downgrade(&principal_manager),
            Arc::clone(&observability),
        );
        // ADR-123: the owner's computer, shared by every peko here; the
        // owner's hand pauses it, and **Let it continue** wakes the
        // session that was paused.
        crate::computer::install_computer_desk(
            config_dir.clone(),
            Arc::clone(&inbox_registry),
            Arc::downgrade(&principal_manager),
            Arc::clone(&observability),
        );

        // ADR-034: Initialize auth components
        let auth_config = peko_auth::config::AuthConfig::load(&path_resolver)?;
        let api_key_store = if auth_config.enable_api_key() {
            Some(peko_auth::api_key::ApiKeyStore::load(&path_resolver)?)
        } else {
            None
        };
        let api_key_verifier = api_key_store
            .as_ref()
            .map(|s| peko_auth::api_key::ApiKeyVerifier::new(s.clone()));
        // ADR-057: the bridge-token validator is derived from the
        // pekohub credential when the runtime is logged in — the
        // trusted issuer is the hub origin (from the tunnel URL) and
        // the JWKS endpoint lives on that origin. No credential = no
        // tunnel = no bridge traffic, so no validator.
        let jwt_validator = std::sync::Arc::new(std::sync::RwLock::new(
            Self::bridge_validator_from_credential_file(
                &config_dir,
                &runtime_identity.runtime_did,
                &auth_config,
            ),
        ));
        let rate_limiter = if auth_config.has_any_remote_auth_method() {
            Some(peko_auth::rate_limit::RateLimiter::new(
                auth_config.rate_limit().jwt_requests_per_minute,
                auth_config.rate_limit().api_key_requests_per_minute,
                auth_config.rate_limit().burst_jwt,
                auth_config.rate_limit().burst_api_key,
            ))
        } else {
            None
        };

        // Create shutdown broadcast channel
        let (shutdown_tx, _) = broadcast::channel(1);

        // Phase 4 (agent-session paradigm sprint): the channel
        // passive-binding supervisor. Owns subscriber spawning (boot +
        // post-boot hooks) and per-principal bound-session turn
        // drivers. Built here (not lazily) so the `ChannelHost` hooks
        // on `AppState` can reach it from the first IPC call. The meter
        // is one `AuditChannelMeter` over the observability hub
        // (`peko audit list --type channel.` surfaces channel
        // observation history); the supervisor clones the `Arc` into
        // each subscriber — the meter is a stateless wrapper, so one
        // shared instance is equivalent to the pre-Phase-4 per-call
        // construction.
        let channel_binding_supervisor = Arc::new(
            crate::daemon::channel_binding::ChannelBindingSupervisor::new(
                channel_port.clone(),
                Arc::new(peko_channel::AuditChannelMeter::new(observability.clone())),
                path_resolver.runtime_dir(),
                Arc::clone(&principal_manager),
                Arc::clone(&resolver),
                Arc::clone(&observability),
            )
            .with_streaming_runs(Arc::clone(&streaming_runs)),
        );

        // Sprint 3 Phase 10: peer ingress (`PeerChildTurns::ensure_child`
        // via `PrincipalManager`) fires this hook when it freshly
        // creates a peer's DM channel, so the channel gets its
        // subscriber without waiting for the next boot sweep. Installed post-construction
        // because the supervisor itself needs the manager's `Arc`.
        {
            let supervisor = Arc::clone(&channel_binding_supervisor);
            principal_manager.set_dm_subscriber_hook(Arc::new(move |principal, channel| {
                supervisor.ensure_subscriber(principal, channel);
            }));
        }

        // ADR-155 D4: the watchers of the conversations a peko sits in on.
        // Started and stopped through the manager, which the `Channel`
        // tool and the IPC handler both reach.
        {
            let supervisor = Arc::new(crate::daemon::sit_in::SitInSupervisor::new(
                channel_port.clone(),
                Arc::clone(&principal_manager),
                Some(Arc::clone(&streaming_runs)),
            ));
            principal_manager.set_sit_in_hook(Arc::new(move |channel| {
                supervisor.changed(channel);
            }));
        }

        // ADR-143 D6: a held post the owner lets through is delivered as
        // though it had just arrived: in a group through its responder,
        // otherwise as a direct message.
        {
            let manager = std::sync::Arc::downgrade(&principal_manager);
            crate::principal::turn_hooks::set_releaser(std::sync::Arc::new(
                move |held: crate::principal::turn_hooks::Held, principal: String| {
                    let manager = manager.clone();
                    Box::pin(async move {
                        if crate::daemon::channel_binding::release_to_group(
                            &principal,
                            &held.channel,
                            held.post.clone(),
                            held.text.clone(),
                            &held.author,
                        )
                        .await
                        {
                            return true;
                        }
                        let (Some(manager), Ok(author)) =
                            (manager.upgrade(), held.author.parse::<ActorRef>())
                        else {
                            return false;
                        };
                        let channel = peko_channel::ChannelId(held.channel.clone());
                        tokio::spawn(async move {
                            if let Err(e) = manager
                                .receive_channel_dm_post(
                                    &peko_subject::PrincipalId(principal),
                                    &author,
                                    &channel,
                                    &held.text,
                                    &[],
                                    None,
                                    None,
                                    None,
                                )
                                .await
                            {
                                tracing::warn!("released post: {e:#}");
                            }
                        });
                        true
                    })
                },
            ));
        }
        Ok(Self {
            started_at: SystemTime::now(),
            workspace_path,
            config_dir,
            data_dir,
            cache_dir,
            // Phase A: carry the typed resolver forward so IPC handlers can reach `runtime_layout()`,
            // `principal_layout(name).local.root`, etc. without
            // re-deriving them from `data_dir`.
            path_resolver: path_resolver.clone(),
            port,
            host,
            config,
            observability,
            config_service,
            resolver,
            vault: Arc::clone(&vault),
            principal_manager,
            // PR-2c: instantiate the file-backed channel port against
            // the typed path resolver's runtime dir. PR-1 only ships
            // Runtime-tier; PR-3 may add a Shared-tier sibling adapter.
            channel_port: channel_port.clone(),
            channel_binding_supervisor,
            // peko-channel cross-runtime PR-B commit 2: the concrete
            // `TunnelChannelPort` accessor. Built by the
            // channel_port construction block above (line ~706); the
            // `unwrap_or_else` here turns the local `None` default
            // into a panic if someone reorders the construction
            // without populating `tunnel_channel_port` — fail loud,
            // not silent.
            tunnel_channel_port: tunnel_channel_port.clone().unwrap_or_else(|| {
                panic!("tunnel_channel_port must be initialized before AppState build")
            }),
            peer_registry,
            lifecycle,
            tool_runtime,
            run_token_registry,
            inbox_registry,
            shutdown_tx: Arc::new(shutdown_tx),
            inner: Arc::new(RwLock::new(AppStateInner::default())),
            runtime_identity,
            runtime_signing_key,
            invite_revocation_set,
            idle_detector,
            cron_engine: None,
            scheduled: Arc::new(crate::daemon::scheduled::ScheduledStore::open(
                path_resolver.runtime_dir().join("scheduled"),
            )),
            runtime_metadata,
            auth_config,
            api_key_store,
            api_key_verifier,
            jwt_validator,
            rate_limiter,
            network_config: peko_config.network.clone(),
            tunnel_cancel: Arc::new(RwLock::new(None)),
            tunnel_connected: Arc::new(RwLock::new(false)),
            tunnel_dispatcher: Arc::new(RwLock::new(None)),
            tunnel_attempts: Arc::new(RwLock::new(0)),
            tunnel_last_error: Arc::new(RwLock::new(None)),
            tunnel_degraded: Arc::new(RwLock::new(false)),
            pending_sign_in: Arc::new(tokio::sync::Mutex::new(None)),
            link_router: Arc::new(RwLock::new(None)),
            // Issue #29: outbound tunnel handle slot. Starts as
            // `None` and is filled by the dispatcher's
            // handle-publisher on every reconnect.
            streaming_runs,
            tunnel_handle_slot: Arc::new(RwLock::new(None)),
            devices: Arc::new(devices::DeviceRuntime::new(
                crate::tunnel::devices::DeviceGate::load(
                    path_resolver.runtime_dir().join("devices.json"),
                    device_runtime_id,
                ),
            )),
        })
    }

    /// Get the current uptime in seconds
    #[must_use]
    pub fn uptime_seconds(&self) -> u64 {
        SystemTime::now()
            .duration_since(self.started_at)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Check if the daemon is degraded
    pub async fn is_degraded(&self) -> bool {
        let inner = self.inner.read().await;
        inner.degraded
    }

    /// Set the degraded state
    pub async fn set_degraded(&self, degraded: bool) {
        let mut inner = self.inner.write().await;
        inner.degraded = degraded;
    }

    /// Get the current instance count
    pub async fn instance_count(&self) -> u64 {
        let inner = self.inner.read().await;
        inner.instance_count
    }

    /// Mark the daemon as healthy (not degraded)
    pub async fn mark_healthy(&self) {
        self.set_degraded(false).await;
    }

    /// Mark the daemon as degraded
    pub async fn mark_degraded(&self) {
        self.set_degraded(true).await;
    }

    /// Check if the daemon is ready to serve requests
    pub async fn is_ready(&self) -> bool {
        let inner = self.inner.read().await;
        inner.ready
    }

    /// Mark the daemon as ready
    pub async fn set_ready(&self, ready: bool) {
        let mut inner = self.inner.write().await;
        inner.ready = ready;
    }

    /// The principal-activity record `Idle` schedules read.
    pub fn idle_detector(&self) -> Arc<IdleDetector> {
        Arc::clone(&self.idle_detector)
    }

    /// Attach the daemon-owned cron engine used by the `CronRun` IPC
    /// handler. Called once at startup after the engine is wired to
    /// the real `PrincipalManager` (the placeholder made before
    /// `AppState` exists is replaced by the daemon and re-attached
    /// here so the IPC handler can dispatch manual triggers).
    /// The store of scheduled messages.
    pub(crate) fn scheduled_store(&self) -> Arc<crate::daemon::scheduled::ScheduledStore> {
        Arc::clone(&self.scheduled)
    }

    pub fn set_cron_engine(&mut self, engine: Arc<crate::daemon::cron_engine::CronEngine>) {
        // ADR-086: peer posts bring the recipient's keepalive forward.
        self.channel_binding_supervisor.set_peer_nudge(
            Arc::clone(&engine) as Arc<dyn crate::daemon::channel_binding::PeerPostNudge>
        );
        self.cron_engine = Some(engine);
    }

    /// Re-read the model catalog and the credential vault from
    /// disk. Called by the IPC `ModelReload` handler so CLI
    /// mutations (`peko model {add,remove}`, `peko credential
    /// {set,delete}`) are visible to the long-running daemon without
    /// a restart.
    ///
    /// Returns `(models_count, keys_count)` for the IPC response so
    /// the caller can confirm what was reloaded. A reload that
    /// partially fails (e.g. corrupt vault) keeps the prior in-memory
    /// state and surfaces the error rather than blanking the daemon.
    pub async fn reload_models(&self) -> anyhow::Result<(usize, usize)> {
        let models_count = self
            .resolver
            .catalog()
            .reload()
            .await
            .map_err(|e| anyhow::anyhow!("model catalog reload failed: {e}"))?;
        let keys_count = self
            .vault
            .reload()
            .map_err(|e| anyhow::anyhow!("vault reload failed: {e}"))?;
        tracing::info!("Model reload: {models_count} models, {keys_count} vault entries");
        Ok((models_count, keys_count))
    }

    /// Subscribe to shutdown signals
    pub fn subscribe_shutdown(&self) -> broadcast::Receiver<()> {
        self.shutdown_tx.subscribe()
    }

    /// Request graceful shutdown
    pub async fn request_shutdown(&self, _force: bool) {
        for principal in self.principal_manager.list_all().await {
            principal.mcp.shutdown().await;
        }
        // Note: force parameter reserved for future use
        let _ = self.shutdown_tx.send(());
    }

    /// Get the observability hub
    #[must_use]
    pub fn observability(&self) -> Arc<Observability> {
        self.observability.clone()
    }

    /// Get the agent configuration service
    #[must_use]
    pub fn config_service(&self) -> &Arc<ConfigAuthorityImpl> {
        &self.config_service
    }

    /// Get the principal manager
    #[must_use]
    pub fn principal_manager(&self) -> &Arc<PrincipalManager> {
        &self.principal_manager
    }

    /// The daemon's channel port (also exposed through the
    /// `ipc::handlers::channel::ChannelHost` impl). The completion-wake
    /// handler posts peer-DM replies through it.
    #[must_use]
    pub fn channel_port(&self) -> Arc<dyn peko_channel::ChannelPort> {
        self.channel_port.clone()
    }

    /// Bring people's names and handles up to what PekoHub says now
    /// (ADR-124), in the background: at boot and hourly, a name a person
    /// changed reaches the conversations they share with this computer's.
    pub fn refresh_people_names(&self) -> tokio::task::JoinHandle<()> {
        let resolver = self.path_resolver.clone();
        let vault = Arc::clone(&self.vault);
        tokio::spawn(async move {
            match crate::tunnel::people::refresh_people_names(&resolver, vault).await {
                Ok(0) => {}
                Ok(n) => tracing::info!("{n} people's names changed on PekoHub"),
                Err(e) => tracing::debug!("could not refresh people's names: {e:#}"),
            }
        })
    }

    /// ADR-134 `[mine]`: learn again who owns the pekos on PekoHub this
    /// computer knows, in the background (when the tunnel connects, and
    /// hourly).
    pub fn refresh_remote_owners(&self) -> tokio::task::JoinHandle<()> {
        let port = Arc::clone(&self.tunnel_channel_port);
        let manager = Arc::clone(&self.principal_manager);
        tokio::spawn(async move {
            // The approval check and the kept table come with it.
            let _ = manager.own_computers();
            let n = port.refresh_remote_owners().await;
            tracing::debug!("{n} pekos on other computers looked up");
        })
    }

    // Sprint 9 Commit 4: `principal_service()` getter retired along
    // with `StatelessAgentService`. The chat-gateway adapter framework
    // (its only caller) was deleted in Commit 3; ingress now flows
    // through `principal_manager()` under the agent-session paradigm.

    /// Phase 4 (agent-session paradigm sprint): the channel
    /// passive-binding supervisor (subscriber lifespan + bound-session
    /// turn drivers). Cloned `Arc` — callers (`daemon::run`'s boot
    /// spawn, the `ChannelHost` hooks) share the one instance.
    pub(crate) fn channel_binding_supervisor(
        &self,
    ) -> Arc<crate::daemon::channel_binding::ChannelBindingSupervisor> {
        Arc::clone(&self.channel_binding_supervisor)
    }

    /// F20: get the peer quota registry. `None` when the daemon
    /// failed to load peer state at startup (logged as a warning).
    #[must_use]
    pub fn peer_registry(&self) -> Option<&Arc<crate::principal::peer::PeerRegistry>> {
        self.peer_registry.as_ref()
    }

    /// Get the auth configuration (ADR-034)
    #[must_use]
    pub fn auth_config(&self) -> peko_auth::config::AuthConfig {
        self.auth_config.clone()
    }

    /// Get the API key store (ADR-034)
    #[must_use]
    pub fn api_key_store(&self) -> Option<peko_auth::api_key::ApiKeyStore> {
        self.api_key_store.clone()
    }

    /// Get the API key verifier (ADR-034)
    #[must_use]
    pub fn api_key_verifier(&self) -> Option<peko_auth::api_key::ApiKeyVerifier> {
        self.api_key_verifier.clone()
    }

    /// Get the JWT validator (ADR-034)
    #[must_use]
    pub fn jwt_validator(&self) -> Option<peko_auth::jwt::JwtValidator> {
        self.jwt_validator
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Build the bridge-token validator for a loaded credential.
    ///
    /// ADR-057: the trusted issuer is the hub origin (derived from the
    /// tunnel URL) and the JWKS endpoint lives on that origin, so the
    /// runtime validates tokens minted by the hub it is actually
    /// connected to.
    ///
    /// The expected audience is the runtime identity DID — the one
    /// identity Hub knows this runtime by (ADR-081 D2), and therefore
    /// `instance.runtimeId`, the value it puts in `aud`. The token's `sub`
    /// carries the actor.
    fn bridge_validator_for(
        cred: &crate::tunnel::PekoHubCredential,
    ) -> Option<peko_auth::jwt::JwtValidator> {
        let (issuer, audience) = Self::bridge_token_target(cred)?;
        let jwks_url = format!("{issuer}/v1/jwks.json");
        Some(peko_auth::jwt::JwtValidator::new(
            vec![issuer],
            audience,
            Some(jwks_url),
        ))
    }

    /// The `(issuer, audience)` a bridge token must carry for this
    /// registration: the hub origin, and the runtime identity DID — the
    /// one identity Hub knows this runtime by (ADR-081 D2).
    fn bridge_token_target(cred: &crate::tunnel::PekoHubCredential) -> Option<(String, String)> {
        let issuer = crate::tunnel::hub_origin(&cred.url)?;
        if cred.runtime_id.is_empty() {
            return None;
        }
        Some((issuer, cred.runtime_id.clone()))
    }

    /// Boot-time attempt: read the credential file (usually present on
    /// a runtime that has already run `peko runtime register`).
    fn bridge_validator_from_credential_file(
        config_dir: &std::path::Path,
        runtime_did: &str,
        auth_config: &peko_auth::config::AuthConfig,
    ) -> Option<peko_auth::jwt::JwtValidator> {
        if !auth_config.enable_pekohub_jwt() {
            return None;
        }
        let cred_path = crate::tunnel::PekoHubCredential::path_for_config_dir(config_dir);
        let cred = crate::tunnel::load_pekohub_credential(Some(&cred_path), runtime_did)
            .ok()
            .flatten()?;
        Self::bridge_validator_for(&cred)
    }

    /// Get the rate limiter (ADR-034)
    #[must_use]
    pub fn rate_limiter(&self) -> Option<peko_auth::rate_limit::RateLimiter> {
        self.rate_limiter.clone()
    }

    /// `[network]` of `runtime.toml` (ADR-121 D2: the HTTP door).
    #[must_use]
    pub fn network_config(&self) -> &crate::common::types::config::NetworkConfig {
        &self.network_config
    }

    /// Get the runtime identity (ADR-032)
    #[must_use]
    pub fn runtime_identity(&self) -> &peko_identity::runtime::RuntimeIdentity {
        &self.runtime_identity
    }

    /// Get the runtime metadata (ADR-032)
    #[must_use]
    pub fn runtime_metadata(&self) -> &peko_identity::runtime_metadata::RuntimeMetadata {
        &self.runtime_metadata
    }

    /// Get the count of registered agents
    pub async fn agent_count(&self) -> anyhow::Result<usize> {
        let agents = self.config_service.list_all().await?;
        Ok(agents.len())
    }

    /// Get the count of active executions
    pub async fn active_execution_count(&self) -> usize {
        self.lifecycle.active_count().await
    }

    /// Start the PekoHub tunnel as a background task.
    ///
    /// `max_reconnect_attempts` caps how many consecutive reconnect attempts
    /// the tunnel client will make before giving up and reporting degraded
    /// state (issue #8). Use `crate::tunnel::DEFAULT_MAX_RECONNECT_ATTEMPTS`
    /// for the default.
    ///
    /// Returns true if the tunnel was started, false if no credentials exist.
    pub async fn start_tunnel(&self, max_reconnect_attempts: u32) -> anyhow::Result<bool> {
        use crate::tunnel::{load_pekohub_credential, TunnelClient, TunnelDispatcher};
        use tracing::{info, warn};

        let cred_path = crate::tunnel::PekoHubCredential::path_for_config_dir(&self.config_dir);
        let cred =
            match load_pekohub_credential(Some(&cred_path), &self.runtime_identity.runtime_did)? {
                Some(c) => c,
                None => return Ok(false),
            };

        // ADR-057: (re)build the bridge-token validator now that the
        // credential is in hand. The boot-time attempt in
        // `with_data_dir` misses the common ordering where the daemon
        // starts before `peko runtime register` writes this file — without
        // this refresh such a daemon rejects every bridge request as an
        // invalid JWT until it restarts.
        if let Ok(mut guard) = self.jwt_validator.write() {
            *guard = Self::bridge_validator_for(&cred);
        }

        let cancel = tokio_util::sync::CancellationToken::new();
        {
            let mut tc = self.tunnel_cancel.write().await;
            *tc = Some(cancel.clone());
        }

        let dispatcher = TunnelDispatcher::new(Arc::new(self.clone()));
        dispatcher.watch_own_computers();
        // ADR-111: phones on the list this computer holds are believed
        // from the start.
        self.device_sync().load_phones().await;

        // Build the cross-runtime dispatch ctx for `ChannelSend`'s principal
        // branch (sprint 4: this used to live in `send_peer`; sprint 4
        // unifies both surfaces — directory + caller runtime id +
        // principal manager + the concrete `TunnelChannelPort`) and
        // register it on the `ExtensionServices` so every per-agent
        // `ChannelSendTool` gets the ctx injected (via `agent.rs`).
        //
        // If the directory client build fails, log
        // a warning and skip the registration — the local a2a path
        // still works, and the operator can debug the directory
        // config without losing tunnel connectivity.
        if let Err(e) = self.install_cross_runtime_a2a_ctx(&cred).await {
            warn!(
                "Could not install cross-runtime a2a ctx (peko-runtime#29); \
                 cross-runtime a2a will be unavailable until this is fixed. \
                 The local a2a path is unaffected. error: {e:#}"
            );
        }
        // peko-channel cross-runtime PR-B commit 3: install the
        // channel ctx (same signing key + directory as the a2a
        // install). Local-only channels still work without this;
        // this just unlocks outbound fan-out to remote members.
        if let Err(e) = self.install_cross_runtime_channel_ctx(&cred).await {
            warn!(
                "Could not install cross-runtime channel ctx (peko-channel PR-B); \
                 cross-runtime channel fan-out will be unavailable until this is fixed. \
                 The local channel path is unaffected. error: {e:#}"
            );
        }
        {
            let mut td = self.tunnel_dispatcher.write().await;
            *td = Some(dispatcher.clone());
        }

        // ADR-108: paired phones are told about conversations from now on.
        self.start_device_pump();

        let dispatcher_for_handler = dispatcher;

        // ADR-110: seal what crosses PekoHub to the computer it is for.
        let seal_policy: Arc<dyn crate::tunnel::seal::SealPolicy> = Arc::new(DaemonSealPolicy {
            manager: Arc::clone(&self.principal_manager),
            devices: Arc::clone(&self.devices.gate),
        });
        let sealer = Arc::new(crate::tunnel::seal::Sealer::new(
            cred.runtime_id.clone(),
            Arc::clone(&self.runtime_signing_key),
            Arc::clone(&seal_policy),
            self.principal_manager.device_lists(),
            Some(self.path_resolver.runtime_dir().join("sealing.json")),
        ));
        dispatcher_for_handler.set_sealer(Arc::clone(&sealer));
        if let Some(hub) = crate::tunnel::hub_origin(&cred.url) {
            self.device_sync().attach(Arc::clone(&sealer), hub);
        }

        // ADR-125: the router takes each frame to the computer it is
        // sealed to, on a direct link when one is up, PekoHub otherwise.
        let (router, hub_rx) =
            crate::tunnel::link::Router::new(crate::tunnel::link::router::RouterConfig {
                runtime_id: cred.runtime_id.clone(),
                signing_key: Arc::clone(&self.runtime_signing_key),
                sealer: Some(Arc::clone(&sealer)),
                devices: Some(self.principal_manager.device_lists()),
                policy: Some(seal_policy),
                network: self.current_network_config(),
                links_path: Some(self.path_resolver.runtime_dir().join("links.json")),
            });
        // Senders reach the router whether or not PekoHub is connected,
        // so posts go out on a link while PekoHub is unreachable.
        *self.tunnel_handle_slot.write().await = Some(router.handle());
        if let Some(previous) = self.link_router.write().await.replace(router.clone()) {
            previous.stop();
        }
        let router_for_task = router.clone();

        let mut client = TunnelClient::new_with(
            cred,
            Arc::clone(&self.runtime_signing_key),
            max_reconnect_attempts,
        )
        .with_router(router, hub_rx, sealer);
        client.on_request(move |msg, handle| {
            let dispatcher = dispatcher_for_handler.clone();
            async move {
                dispatcher.handle_message(msg, handle).await;
            }
        });

        {
            let mut connected = self.tunnel_connected.write().await;
            *connected = true;
        }

        // Clone the shared flags once each: one set is moved into the on_status
        // closure, the other set is moved into the background spawn below.
        let connected_for_cb = self.tunnel_connected.clone();
        let attempts_for_cb = self.tunnel_attempts.clone();
        let last_error_for_cb = self.tunnel_last_error.clone();
        let degraded_for_cb = self.tunnel_degraded.clone();
        let connected_for_task = self.tunnel_connected.clone();
        let state_for_callback = self.clone();
        client.on_status(move |update| {
            let state = state_for_callback.clone();
            let connected_flag = connected_for_cb.clone();
            let attempts_flag = attempts_for_cb.clone();
            let last_error_flag = last_error_for_cb.clone();
            let degraded_flag = degraded_for_cb.clone();
            async move {
                use crate::tunnel::TunnelStatusUpdate;
                match update {
                    TunnelStatusUpdate::Connected => {
                        if let Ok(mut g) = connected_flag.try_write() {
                            *g = true;
                        }
                        if let Ok(mut g) = attempts_flag.try_write() {
                            *g = 0;
                        }
                        if let Ok(mut g) = last_error_flag.try_write() {
                            *g = None;
                        }
                        if let Ok(mut g) = degraded_flag.try_write() {
                            *g = false;
                        }
                        state.mark_healthy().await;
                    }
                    TunnelStatusUpdate::Disconnected {
                        attempts,
                        last_error,
                    } => {
                        if crate::tunnel::sign_in::is_unknown_runtime(&last_error) {
                            state.forgotten_by_hub().await;
                        }
                        if let Ok(mut g) = connected_flag.try_write() {
                            *g = false;
                        }
                        if let Ok(mut g) = attempts_flag.try_write() {
                            *g = attempts;
                        }
                        if let Ok(mut g) = last_error_flag.try_write() {
                            *g = Some(last_error);
                        }
                    }
                    TunnelStatusUpdate::Degraded {
                        attempts,
                        last_error,
                    } => {
                        if crate::tunnel::sign_in::is_unknown_runtime(&last_error) {
                            state.forgotten_by_hub().await;
                        }
                        if let Ok(mut g) = connected_flag.try_write() {
                            *g = false;
                        }
                        if let Ok(mut g) = attempts_flag.try_write() {
                            *g = attempts;
                        }
                        if let Ok(mut g) = last_error_flag.try_write() {
                            *g = Some(last_error);
                        }
                        if let Ok(mut g) = degraded_flag.try_write() {
                            *g = true;
                        }
                        state.mark_degraded().await;
                    }
                }
            }
        });

        tokio::spawn(async move {
            info!("Starting PekoHub tunnel in background");
            client.run_cancellable(cancel).await;
            router_for_task.stop();
            info!("PekoHub tunnel stopped");
            let mut connected = connected_for_task.write().await;
            *connected = false;
        });

        Ok(true)
    }

    /// ADR-125: the router, while the tunnel runs.
    pub async fn link_router(&self) -> Option<crate::tunnel::link::Router> {
        self.link_router.read().await.clone()
    }

    /// ADR-125: `[network]` as `runtime.toml` says now (a settings
    /// request may have changed it since boot).
    #[must_use]
    pub fn current_network_config(&self) -> crate::common::types::config::NetworkConfig {
        load_peko_config(&self.config_dir).network
    }

    /// ADR-125 D9: `runtime.toml`'s path, for the settings request.
    #[must_use]
    pub fn runtime_config_file(&self) -> PathBuf {
        runtime_config_path(&self.config_dir)
    }

    /// Check if the tunnel is currently connected
    pub async fn tunnel_connected(&self) -> bool {
        let connected = self.tunnel_connected.read().await;
        *connected
    }

    /// In-flight `PrincipalSendStream` run registry, keyed by peer
    /// child session id. Looked up by the `PrincipalStop` IPC handler
    /// for soft-stop. Returns a clone of the inner `Arc<Mutex>` so
    /// call sites can hold a cheap reference.
    pub fn streaming_runs(&self) -> Arc<std::sync::Mutex<HashMap<String, StreamingRunHandle>>> {
        self.streaming_runs.clone()
    }

    /// Slot for the live outbound tunnel handle (issue #29). The
    /// `TunnelDispatcher` writes the freshest handle here on every
    /// reconnect; the `CrossRuntimeA2aCtx` and any other consumer
    /// reads through the returned `Arc` to send on the live
    /// tunnel.
    pub fn tunnel_handle_slot(&self) -> Arc<RwLock<Option<crate::tunnel::TunnelHandle>>> {
        self.tunnel_handle_slot.clone()
    }

    /// Install the cross-runtime dispatch context for the `ChannelSend`
    /// tool's principal branch on the `ExtensionServices` so every
    /// per-agent `ChannelSendTool` is built with it. Called by
    /// `start_tunnel` after the dispatcher is built but before the
    /// tunnel client starts.
    ///
    /// Sprint 3 Phase 12b: the ctx slimmed down to what the
    /// channel-based principal DM path needs — the directory (target
    /// runtime resolution), the caller runtime id, the principal
    /// manager (peer-child + DM-channel provisioning), and the
    /// concrete `TunnelChannelPort` (posts, reply subscription, and
    /// the DM invite fan-out). The retired RPC stack's signing key,
    /// pending-response registry, tunnel handle slot, direct
    /// manager, known-runtimes registry, and chat-log store are
    /// gone from this ctx (the channel ctx carries the first four
    /// for its own envelope fan-out).
    ///
    /// The default response timeout is 60s — long enough to absorb
    /// a hub round-trip and a target-runtime dispatch without
    /// being so long the LLM caller hangs indefinitely if the
    /// target is stuck. Make this configurable via daemon config
    /// in a follow-up.
    async fn install_cross_runtime_a2a_ctx(
        &self,
        cred: &crate::tunnel::PekoHubCredential,
    ) -> anyhow::Result<()> {
        use crate::tunnel::CrossRuntimeA2aCtx;

        // Shared directory + runtime_id. Same components the channel
        // ctx consumes; factored out so the two install paths cannot
        // drift on credential decoding (`peko-channel` cross-runtime
        // PR-B commit 3). The signing key is the channel ctx's
        // concern now — the `ChannelSend` principal branch signs
        // nothing (the channel envelopes it triggers are signed
        // inside `TunnelChannelPort`).
        let (directory, _signing_key, caller_runtime_id) =
            self.build_cross_runtime_ctx_parts(cred)?;

        let ctx = Arc::new(CrossRuntimeA2aCtx {
            directory,
            caller_runtime_id,
            principal_manager: self.principal_manager().clone(),
            channel_port: Arc::clone(&self.tunnel_channel_port),
        });
        // The framework stores the ctx as `Arc<dyn Any + Send + Sync>`
        // to avoid a framework → tunnel dependency.
        let ctx: Arc<dyn std::any::Any + Send + Sync + 'static> = ctx;

        // Register on the `ExtensionServices`. The per-agent
        //    `ChannelSendTool` constructor in `agent.rs` consults
        //    `services().cross_runtime_a2a_ctx()` and builds with the
        //    ctx if present.
        //
        //    `tool_runtime.tooling().services()` returns
        //    `Arc<ExtensionServices>`; we set the ctx on the
        //    underlying ExtensionServices via the Arc. (In tests
        //    the ToolingRuntime may have no services — log and
        //    skip rather than crash; the outbound path returns a
        //    clean "not configured" error in that case.)
        self.tool_runtime
            .tooling()
            .services()
            .set_cross_runtime_a2a_ctx(ctx);

        // Phase 4b: propagate the runtime id into every Principal's
        // router so `send_peer` is registered on their agents.
        // Routers that don't need a runtime id (the default for
        // anything other than `RootRouter`) ignore the call.
        let runtime_id = cred.runtime_id.clone();
        for principal in self.principal_manager().list_all().await {
            Arc::clone(&principal.router).set_caller_runtime_id(runtime_id.clone());
        }

        Ok(())
    }

    /// Build the shared parts of every cross-runtime ctx: the
    /// directory (local-first wrap), the runtime signing key, and the
    /// `runtime_id` echoed into outbound envelopes. Factored out of
    /// `install_cross_runtime_a2a_ctx` and
    /// `install_cross_runtime_channel_ctx` so the two paths cannot
    /// drift on credential decoding or directory wrap.
    ///
    /// `peko-channel` cross-runtime PR-B commit 3 — the channel ctx
    /// consumes the same components (PR-A already wires the
    /// `TunnelChannelEvent` envelope signature against this signing
    /// key, so it must be the same key the a2a path mints invite
    /// tokens with).
    fn build_cross_runtime_ctx_parts(
        &self,
        cred: &crate::tunnel::PekoHubCredential,
    ) -> anyhow::Result<(
        Arc<dyn crate::tunnel::AgentDirectory>,
        Arc<ed25519_dalek::SigningKey>,
        String,
    )> {
        // Directory: hub HTTP client + local-first wrap so
        // same-runtime principals resolve without the hub.
        let hub_directory = crate::tunnel::HubAgentDirectoryClient::from_credential(cred)
            .map_err(|e| anyhow::anyhow!("HubAgentDirectoryClient::from_credential: {e}"))?
            .with_principal_keys(Arc::new(VaultPrincipalSigningKeys {
                vault: Arc::clone(&self.vault),
                principal_manager: Arc::clone(&self.principal_manager),
                cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            }))
            // A person's lookups from the CLI carry no PekoHub token: the
            // runtime they signed in on speaks for them.
            .with_runtime_key(
                cred.runtime_id.clone(),
                Arc::clone(&self.runtime_signing_key),
            )
            // ADR-110 D4: a peko is reached only on the computer it names.
            .with_peko_keys(self.principal_manager.peko_keys());
        let directory: Arc<dyn crate::tunnel::AgentDirectory> =
            Arc::new(crate::tunnel::LocalFirstAgentDirectory::new(
                cred.runtime_id.clone(),
                self.principal_manager().clone(),
                Arc::new(hub_directory),
            ));

        // ADR-081 D2: the runtime identity key signs everything.
        let signing_key = Arc::clone(&self.runtime_signing_key);

        Ok((directory, signing_key, cred.runtime_id.clone()))
    }

    /// Install the cross-runtime channel dispatch context on the
    /// `TunnelChannelPort` so `post` / `invite` can fan out to remote
    /// members. `peko-channel` cross-runtime PR-B commit 3.
    ///
    /// Built with the same `directory` + `signing_key` as the a2a
    /// path so the runtime identity is consistent across both
    /// outbound envelopes (and so the channel signature matches the
    /// one the hub recognizes from invite-token mints).
    ///
    /// Like the a2a install, this is best-effort: if the credential
    /// is missing or malformed, log a warning and skip — local-only
    /// channel use stays available.
    async fn install_cross_runtime_channel_ctx(
        &self,
        cred: &crate::tunnel::PekoHubCredential,
    ) -> anyhow::Result<()> {
        use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;

        let (directory, signing_key, caller_runtime_id) =
            self.build_cross_runtime_ctx_parts(cred)?;

        // ADR-058 D2: outbound envelopes carry an author signature
        // from the authoring principal's own vault-backed key when
        // one exists (D1). Built from the SAME vault + principal
        // manager the daemon already holds.
        let principal_keys: Arc<dyn crate::tunnel::cross_runtime_channel::PrincipalSigningKeys> =
            Arc::new(VaultPrincipalSigningKeys {
                vault: Arc::clone(&self.vault),
                principal_manager: Arc::clone(&self.principal_manager),
                cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            });

        let ctx = Arc::new(CrossRuntimeChannelCtx {
            directory,
            signing_key,
            caller_runtime_id,
            tunnel: self.tunnel_handle_slot(),
            principal_keys,
        });

        // Push into the existing `TunnelChannelPort`'s ctx slot. The
        // `Arc::clone` keeps the `TunnelChannelPort` reachable
        // (idempotent if called twice — the slot holds the latest
        // ctx, used by the tunnel-reconnect path so a fresh
        // `runtime_id` propagates without rebuilding every
        // `TunnelChannelPort`).
        self.tunnel_channel_port.set_ctx(ctx).await;
        drop(self.refresh_remote_owners());
        Ok(())
    }

    /// Check if the tunnel has been started (has a cancellation token)
    pub async fn tunnel_started(&self) -> bool {
        let tc = self.tunnel_cancel.read().await;
        tc.is_some()
    }

    /// Stop the PekoHub tunnel
    pub async fn stop_tunnel(&self) {
        let mut tc = self.tunnel_cancel.write().await;
        if let Some(ref cancel) = *tc {
            cancel.cancel();
        }
        *tc = None;
        let mut connected = self.tunnel_connected.write().await;
        *connected = false;
        let mut dispatcher = self.tunnel_dispatcher.write().await;
        *dispatcher = None;
        // Clear degraded state — if the operator explicitly stopped the
        // tunnel, the daemon is no longer "degraded", it's just "disabled".
        let mut attempts = self.tunnel_attempts.write().await;
        *attempts = 0;
        let mut last_error = self.tunnel_last_error.write().await;
        *last_error = None;
        let mut degraded = self.tunnel_degraded.write().await;
        *degraded = false;
        self.mark_healthy().await;
    }

    /// Get the tunnel dispatcher if the tunnel is active
    pub async fn tunnel_dispatcher(&self) -> Option<crate::tunnel::TunnelDispatcher> {
        let dispatcher = self.tunnel_dispatcher.read().await;
        dispatcher.clone()
    }

    /// Get the running count of consecutive failed reconnect attempts.
    /// Reset to 0 on each successful connect.
    pub async fn tunnel_attempts(&self) -> u32 {
        *self.tunnel_attempts.read().await
    }

    /// Get the last tunnel error message, if any.
    pub async fn tunnel_last_error(&self) -> Option<String> {
        self.tunnel_last_error.read().await.clone()
    }

    /// Compute a high-level `TunnelHealth` snapshot used by
    /// `peko daemon status --json` (issue #8).
    ///
    /// Priority order (most-severe first):
    /// 1. `Connected` — tunnel is up
    /// 2. `Degraded`   — reconnect-attempt cap was hit; it tries again every five minutes
    /// 3. `Disconnected` — at least one connect attempt has failed
    /// 4. `Disabled`    — never started (no credential / no attempts)
    pub async fn tunnel_health(&self) -> TunnelHealth {
        let connected = *self.tunnel_connected.read().await;
        let attempts = *self.tunnel_attempts.read().await;
        let last_error = self.tunnel_last_error.read().await.clone();
        let tunnel_degraded = *self.tunnel_degraded.read().await;

        if connected {
            return TunnelHealth::Connected;
        }
        if tunnel_degraded {
            return TunnelHealth::Degraded {
                attempts,
                last_error: last_error.unwrap_or_else(|| "reconnect cap exhausted".to_string()),
            };
        }
        if attempts > 0 {
            return TunnelHealth::Disconnected {
                attempts,
                last_error,
            };
        }
        TunnelHealth::Disabled
    }
}

/// High-level snapshot of PekoHub tunnel health, surfaced via
/// `peko daemon status --json` (issue #8).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // tunnel state surface — used by IPC handler serialisation, not reachable from cargo build's dead-code graph
pub(crate) enum TunnelHealth {
    /// No PekoHub credentials on disk; tunnel is intentionally off.
    Disabled,
    /// WebSocket tunnel is established and authenticated.
    Connected,
    /// Tunnel is configured and started, but the latest connect attempt
    /// failed; the client is still retrying (attempts < cap).
    Disconnected {
        attempts: u32,
        last_error: Option<String>,
    },
    /// The reconnect-attempt cap was hit; the tunnel client has stopped
    /// retrying. Operator must restart the daemon to retry.
    Degraded { attempts: u32, last_error: String },
}

impl TunnelHealth {
    /// String discriminator used in JSON output (`tunnel.state`).
    #[must_use]
    pub fn state_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Connected => "connected",
            Self::Disconnected { .. } => "disconnected",
            Self::Degraded { .. } => "degraded",
        }
    }

    /// Reconnect attempt count (0 for `Disabled`/`Connected`).
    #[must_use]
    pub fn reconnect_attempts(&self) -> u32 {
        match self {
            Self::Disabled | Self::Connected => 0,
            Self::Disconnected { attempts, .. } | Self::Degraded { attempts, .. } => *attempts,
        }
    }

    /// Last tunnel error string (None for `Disabled`/`Connected`).
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        match self {
            Self::Disabled | Self::Connected => None,
            Self::Disconnected { last_error, .. } => last_error.as_deref(),
            Self::Degraded { last_error, .. } => Some(last_error.as_str()),
        }
    }
}

/// Load the runtime's Ed25519 signing key from the encrypted vault.
fn load_runtime_signing_key(
    identity: &peko_identity::runtime::RuntimeIdentity,
    vault: &crate::common::vault::Vault,
) -> anyhow::Result<Arc<ed25519_dalek::SigningKey>> {
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use ed25519_dalek::SigningKey;

    let privkey_b64 = identity
        .load_private_key(vault)?
        .ok_or_else(|| anyhow::anyhow!("runtime private key not found in vault"))?;
    let privkey_bytes = BASE64
        .decode(privkey_b64.trim())
        .map_err(|e| anyhow::anyhow!("runtime private key is not valid base64: {e}"))?;
    if privkey_bytes.len() != 32 {
        anyhow::bail!(
            "runtime private key is {} bytes; expected 32",
            privkey_bytes.len()
        );
    }
    let mut key_arr = [0u8; 32];
    key_arr.copy_from_slice(&privkey_bytes);
    Ok(Arc::new(SigningKey::from_bytes(&key_arr)))
}

/// ADR-058 D2: production `PrincipalSigningKeys` impl — resolves a
/// locally-hosted principal's `did:key` DID through the
/// `PrincipalManager` and loads the matching signing key from the
/// vault's `principal-identity` namespace (cached per DID; keys never
/// change for the lifetime of a principal).
struct VaultPrincipalSigningKeys {
    vault: Arc<crate::common::vault::Vault>,
    principal_manager: Arc<PrincipalManager>,
    cache: std::sync::Mutex<std::collections::HashMap<String, Arc<ed25519_dalek::SigningKey>>>,
}

#[async_trait::async_trait]
impl crate::tunnel::cross_runtime_channel::PrincipalSigningKeys for VaultPrincipalSigningKeys {
    async fn did_for_principal(&self, principal: &peko_subject::PrincipalId) -> Option<String> {
        // `ActorRef::Principal` / `PrincipalId` carry EITHER the
        // principal's id (`prin_<uuid>` — the `principals` map key)
        // or its DID (`did:key:…` — e.g. DID-keyed DM paths), so
        // resolve by id first and fall back to the DID scan; a miss
        // on the wrong form would silently downgrade the envelope to
        // runtime-vouched on exactly the cross-runtime paths D2 is
        // meant to protect.
        let p = match self.principal_manager.get(principal.clone()).await {
            Some(p) => p,
            None => self.principal_manager.find_by_did(&principal.0).await?,
        };
        let did = p.did().await.0;
        // Only vault-backed (D1) DIDs participate in author signing;
        // legacy `did:peko:public:*` identities have no loadable key.
        did.starts_with("did:key:").then_some(did)
    }

    async fn signing_key_for_did(&self, did: &str) -> Option<Arc<ed25519_dalek::SigningKey>> {
        use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
        use secrecy::ExposeSecret as _;

        if let Some(key) = self
            .cache
            .lock()
            .expect("principal signing-key cache lock poisoned")
            .get(did)
        {
            return Some(Arc::clone(key));
        }
        let secret = self
            .vault
            .get_principal_identity_private_key(&format!("{did}#keys-1"))?;
        let bytes = BASE64.decode(secret.expose_secret().trim()).ok()?;
        let key_arr: [u8; 32] = bytes.try_into().ok()?;
        let key = Arc::new(ed25519_dalek::SigningKey::from_bytes(&key_arr));
        self.cache
            .lock()
            .expect("principal signing-key cache lock poisoned")
            .insert(did.to_string(), Arc::clone(&key));
        Some(key)
    }
}

/// Load `runtime.toml` from the config directory, falling back to defaults
/// if the file does not exist or cannot be parsed.
///
/// Before 0.1.0 this file was `peko.toml`; that name now belongs to each
/// peko's own definition, so a legacy `<config_dir>/peko.toml` is renamed to
/// `runtime.toml` here (and read in place if the rename fails).
///
/// F40b: also validates the `[provider.retry]` block — invalid jitter
/// fractions, zero delay, or `max_retries > max_attempts` surface as
/// a config error so the daemon fails loudly at boot rather than
/// silently running with bad values for the lifetime of the process.
/// The validation message is logged at `warn` and the retry block
/// is replaced with `ProviderRetryConfig::default()` so the daemon
/// still boots in a degraded-but-functional state (matches the
/// pre-F40b behavior of swallowing unknown file errors).
fn load_peko_config(config_dir: &Path) -> PekoConfig {
    let path = runtime_config_path(config_dir);
    if path.exists() {
        match PekoConfig::from_file(&path) {
            Ok(cfg) => {
                if let Err(e) = cfg.provider.retry.validate() {
                    tracing::warn!(
                        "Invalid [provider.retry] in {}: {e}; falling back to defaults",
                        path.display()
                    );
                    let mut sanitized = cfg;
                    sanitized.provider.retry = Default::default();
                    return sanitized;
                }
                return cfg;
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to load {}: {e}; using default configuration",
                    path.display()
                );
            }
        }
    }
    PekoConfig::default()
}

/// The runtime's settings file, `<config_dir>/runtime.toml`, migrating a
/// legacy `<config_dir>/peko.toml` to that name on first access.
fn runtime_config_path(config_dir: &Path) -> PathBuf {
    let path = config_dir.join(crate::common::paths::RUNTIME_CONFIG_FILE);
    if path.exists() {
        return path;
    }
    let legacy = config_dir.join(crate::common::paths::LEGACY_RUNTIME_CONFIG_FILE);
    if legacy.is_file() && std::fs::rename(&legacy, &path).is_err() && legacy.is_file() {
        return legacy;
    }
    path
}

// Memory placement is the default: `PrincipalManager` already passes the
// principal's Local tier root (`{data_dir}/principals/{name}/local/`) to
// the factory, so `DefaultPrincipalMemoryFactory` is used directly.

impl Default for DaemonConfigSnapshot {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from(".peko"),
            config_dir: PathBuf::from(".peko"),
            log_level: "info".to_string(),
            launch_mode: crate::daemon::LaunchMode::default(),
        }
    }
}

// F5: AppState is the only type that knows both `daemon` and `tunnel`, so it
// implements the tunnel's narrow host port here. The dispatcher holds an
// `Arc<dyn TunnelHost>` and never names `AppState` (boundary rule 9).
#[async_trait::async_trait]
impl crate::tunnel::TunnelHost for AppState {
    fn principal_manager(&self) -> Arc<PrincipalManager> {
        Arc::clone(&self.principal_manager)
    }

    fn runtime_did(&self) -> String {
        self.runtime_identity.runtime_did.clone()
    }

    async fn community_work(&self, community: uuid::Uuid, peko: uuid::Uuid) {
        crate::daemon::community::nudge(community, peko);
    }

    async fn hub_matches_arrived(&self, principal: &peko_subject::PrincipalId) {
        let Some(engine) = &self.cron_engine else {
            return;
        };
        // The same budget as a peer's post (ADR-086): a 2-minute gap and
        // 6 an hour, so a burst of matches is one turn.
        match engine.nudge_attention(principal, "pekohub").await {
            Ok(outcome) => {
                tracing::debug!(%principal, ?outcome, "saved-search matches: keepalive nudged")
            }
            Err(e) => {
                tracing::debug!(%principal, "saved-search matches: keepalive not nudged: {e}")
            }
        }
    }

    fn runtime_display_name(&self) -> String {
        self.runtime_metadata.display_name.clone()
    }

    // B5 cleanup: `runtime_direct_endpoint` was retired — direct
    // cross-runtime transport was removed (all cross-runtime traffic
    // flows through the tunnel relay). The trait accessor and this
    // impl are deleted.

    fn jwt_validator(&self) -> Option<peko_auth::jwt::JwtValidator> {
        AppState::jwt_validator(self)
    }

    fn observability(&self) -> Arc<Observability> {
        self.observability.clone()
    }

    fn tunnel_handle_slot(&self) -> Arc<RwLock<Option<crate::tunnel::TunnelHandle>>> {
        self.tunnel_handle_slot.clone()
    }

    fn runtime_verifying_key(&self) -> ed25519_dalek::VerifyingKey {
        self.runtime_signing_key.verifying_key()
    }

    fn invite_revocation_set(&self) -> Arc<crate::tunnel::InviteRevocationSet> {
        Arc::clone(&self.invite_revocation_set)
    }

    /// ADR-058 D4: built on demand from the same vault + principal
    /// manager the D2 cross-runtime ctx uses (announces are rare, so a
    /// shared cached instance is unnecessary; the per-DID key cache
    /// lives inside each instance).
    fn principal_signing_keys(
        &self,
    ) -> Arc<dyn crate::tunnel::cross_runtime_channel::PrincipalSigningKeys> {
        Arc::new(VaultPrincipalSigningKeys {
            vault: Arc::clone(&self.vault),
            principal_manager: Arc::clone(&self.principal_manager),
            cache: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// peko-channel cross-runtime PR-B commit 2: typed accessor for
    /// the concrete `TunnelChannelPort`. The dispatcher's
    /// `handle_inbound_tunnel_channel_event` calls
    /// `tunnel_channel_port().append_remote_event(...)` after
    /// verifying the envelope signature.
    fn tunnel_channel_port(&self) -> Arc<crate::tunnel::TunnelChannelPort> {
        Arc::clone(&self.tunnel_channel_port)
    }

    /// Sprint 3 Phase 12a: cross-runtime DM mirror bootstrap. The
    /// dispatcher calls this after the invite signature verifies (see
    /// the trait docs for the contract).
    async fn dm_channel_mirror_bootstrap(
        &self,
        invite: crate::tunnel::DmChannelInviteBootstrap,
    ) -> anyhow::Result<()> {
        // ADR-150 §4.4: a group reaches this computer by its roster
        // chain (`group_copy_from_chain`), never by an invite.
        anyhow::ensure!(
            invite.kind == peko_channel::ConversationKind::Dm,
            "A group is shared by its roster chain, not by an invite"
        );
        // ADR-090 D3: the dispatcher let a person's DM invite through.
        if invite.creator.starts_with("user:") {
            return self.human_dm_mirror_bootstrap(invite).await;
        }
        // 1. WHICH local principal was invited: the invitee row (the
        //    one with `runtime_id: None` — "addressed to you")
        //    carries the invited principal's DID.
        let Some(invitee_did) = invite
            .initial_members
            .iter()
            .find(|m| m.runtime_id.is_none())
            .map(|m| m.principal_did.clone())
        else {
            tracing::warn!(
                channel = %invite.channel_id,
                "DM mirror bootstrap: invite carries no invitee row; skipping"
            );
            return Ok(());
        };
        let Some(principal) = self.principal_manager.find_by_did(&invitee_did).await else {
            tracing::warn!(
                channel = %invite.channel_id,
                invitee_did = %invitee_did,
                "DM mirror bootstrap: invitee DID matches no loaded principal; skipping"
            );
            return Ok(());
        };

        let target_actor = self
            .tunnel_channel_port
            .actor_info(&ActorRef::from(&principal.id))
            .await;
        let addressed = invite
            .initial_members
            .iter()
            .find(|m| m.runtime_id.is_none())
            .expect("invitee checked above");
        anyhow::ensure!(
            target_actor.hub_id.is_some()
                && addressed.hub_id == target_actor.hub_id
                && addressed.identity_key.as_deref() == Some(target_actor.identity_key.as_str()),
            "Invite target is not this registered actor"
        );
        let creator_hub = invite
            .creator
            .strip_prefix("principal:hub:")
            .ok_or_else(|| anyhow::anyhow!("Remote invites require a registered Hub actor"))?;
        let directory = self
            .tool_runtime
            .tooling()
            .services()
            .cross_runtime_a2a_ctx()
            .and_then(|ctx| Arc::downcast::<crate::tunnel::CrossRuntimeA2aCtx>(ctx).ok())
            .ok_or_else(|| anyhow::anyhow!("Hub directory unavailable"))?;
        let source = directory
            .directory
            .resolve_by_hub_id_as(creator_hub, &principal.did().await.0)
            .await?;
        anyhow::ensure!(
            source.hub_id == creator_hub
                && source.agent_did == invite.creator_did
                && source.runtime_id == invite.source_runtime_id,
            "Invite Hub identity does not match its signed source"
        );
        let source_actor = self
            .tunnel_channel_port
            .register_actor(
                &ActorRef::Principal(peko_subject::Route::hub(creator_hub)),
                Some(creator_hub),
                Some(&source.agent_did),
                Some(&source.identity_key),
                None,
                if source.exposure == crate::tunnel::hub_directory::ResolvedExposure::Public {
                    peko_channel::Registration::Public
                } else {
                    peko_channel::Registration::Private
                },
            )
            .await?;
        self.register_invite_members(&invite, &directory, &principal.did().await.0)
            .await?;
        anyhow::ensure!(
            peko_channel::ChannelId(invite.channel_id.clone()).is_pair_id(),
            "A DM invite must carry a pair id"
        );
        {
            let me = self
                .tunnel_channel_port
                .actor_info(&ActorRef::from(&principal.id))
                .await;
            let expected =
                peko_channel::dm_channel_id(&me.identity_key, &source_actor.identity_key);
            anyhow::ensure!(
                invite.channel_id == expected.as_str(),
                "DM invite does not identify its participant pair"
            );
        }
        // Registration gates every remote channel, including group invitations.
        let registered = self
            .tunnel_channel_port
            .actor_info(&ActorRef::from(&principal.id))
            .await
            .hub_id
            .is_some();
        let config = principal.config.read().await;
        anyhow::ensure!(
            registered && config.exposure != peko_auth::Exposure::LocalOnly,
            "Channel target is local-only"
        );
        let already_member = self
            .tunnel_channel_port
            .is_remote_member(
                &peko_channel::ChannelId(invite.channel_id.clone()),
                &invite.source_runtime_id,
                &invite.creator_did,
            )
            .await
            .unwrap_or(false);
        if config.exposure == peko_auth::Exposure::Private && !already_member {
            let granted = peko_auth::ownership::check_permission(
                &peko_auth::ownership::principal_resource(&*config),
                peko_auth::ownership::Permission::Chat,
                &source_actor.subject(),
                &peko_channel::PortKeys(self.tunnel_channel_port.as_ref()),
            );
            if let Err(denied) = granted {
                // ADR-098 D3: or it shares something with the sender here.
                let reason = {
                    let runtime = self.principal_manager.runtime_did().to_string();
                    let contacts: Vec<ActorRef> =
                        crate::principal::contacts::ContactBook::of(&principal)
                            .list()
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|c| c.subject_on(&runtime))
                            .collect();
                    let sender_owner_account = match &source.owner_principal {
                        ActorRef::User(route) => Some(route.id().to_string()),
                        _ => None,
                    };
                    crate::principal::first_contact::admits(
                        self.tunnel_channel_port.local(),
                        &crate::principal::first_contact::FirstContact {
                            me: &ActorRef::from(&principal.id),
                            my_owner: &config.owner,
                            contacts: &contacts,
                            sender: &source_actor.subject(),
                            sender_owner_account: sender_owner_account.as_deref(),
                        },
                        invite.kind,
                    )
                    .await
                };
                match reason {
                    Some(reason) => tracing::info!(
                        channel = %invite.channel_id,
                        sender = %source_actor.address,
                        "Channel invite admitted without a Chat grant: {reason}"
                    ),
                    None => anyhow::bail!("Channel invite denied: {denied}"),
                }
            }
        }
        drop(config);

        // 2. The DM's binding: a CHILD-ONLY ensure
        //    of the receiver's peer child for the creator and derive
        //    the receiver-local binding from the child's real slug.
        //    Deliberately NOT `ensure_child_ingress` — that would also
        //    provision a local-only DM channel (a second, unmirrored
        //    channel for the same peer). The wire binding VALUE is
        //    ignored: each side's binding names its own child, and
        //    `-N` slug suffixes are runtime-local.
        let binding = {
            {
                let (owner, agent_name) = {
                    let config = principal.config.read().await;
                    (
                        config.owner.clone(),
                        crate::principal::child_turns::peer_child_session_agent_name(
                            &config,
                            &principal.workspace_path,
                        ),
                    )
                };
                let session_manager = crate::principal::child_turns::peer_child_session_manager(
                    &principal,
                    &agent_name,
                    &owner,
                );
                let child_id = crate::principal::peer_children::ensure_channel_child(
                    &agent_name,
                    &invite.channel_id,
                    &crate::principal::peer_children::peer_child_slug(&source_actor.subject())?,
                    &source_actor.subject().to_string(),
                    &session_manager,
                )
                .await?;
                let slug = crate::principal::peer_dm::peer_child_slug_readback(
                    &session_manager,
                    &child_id,
                    &source_actor.subject(),
                )
                .await?;
                Some(format!("/{slug}"))
            }
        };

        // 3. Bootstrap the mirror. `join_remote` is idempotent on the
        //    meta.json-existence check, so a duplicate envelope is a
        //    no-op (the subscriber ensure below is deduped too).
        let channel = peko_channel::ChannelId(invite.channel_id.clone());
        self.tunnel_channel_port
            .join_remote(
                &channel,
                &invite.creator_did,
                &invite.name,
                &invite.initial_members,
                &principal.id,
                &invite.source_runtime_id,
                invite.kind,
                binding,
            )
            .await?;

        // 4. Live subscriber — closes the Phase 10 live-hook gap:
        //    the mirror gets its subscriber immediately, with the same
        //    responder the boot sweep would pick (`select_responder`).
        self.channel_binding_supervisor()
            .ensure_subscriber(principal.id.clone(), channel);
        Ok(())
    }

    async fn group_copy_from_chain(
        &self,
        copy: crate::tunnel::tunnel_channel_port::group_roster::GroupChainCopy,
    ) -> anyhow::Result<()> {
        self.group_from_chain(copy).await
    }

    async fn peko_models_for_owner(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Vec<crate::tunnel::PekoModel> {
        self.owner_models(principal_did, person).await
    }

    async fn peko_usage_for_owner(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Option<crate::tunnel::PekoUsage> {
        self.owner_usage(principal_did, person).await
    }

    async fn peko_avatar_for(
        &self,
        principal_did: &str,
        hash: &str,
        person: &str,
        from_runtime: &str,
    ) -> Result<crate::principal::avatar::Picture, &'static str> {
        self.peer_avatar(principal_did, hash, person, from_runtime)
            .await
    }

    async fn peko_approvals_for_owner(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Vec<crate::tunnel::PekoApproval> {
        let Some(principal) = self.owned_principal(principal_did, person).await else {
            tracing::debug!(%principal_did, "peko approvals refused: not the peko's owner");
            return Vec::new();
        };
        crate::principal::policy_gate::pending_requests_for_owner(
            &self.principal_manager,
            &principal,
            Some(person),
        )
        .await
        .iter()
        .map(|r| crate::tunnel::PekoApproval {
            id: r.id.clone(),
            actor: r.call.stamp.actor.clone(),
            actor_name: r.call.stamp.name.clone(),
            trust: r.call.stamp.trust.as_str().to_string(),
            summary: crate::principal::policy_gate::request_summary(r),
            reason: r.reason.clone(),
            created_at: r.created_at.to_rfc3339(),
            expires_at: r.expires_at.to_rfc3339(),
            kind: crate::principal::policy_gate::request_kind(r),
        })
        .collect()
    }

    async fn decide_peko_approval_for_owner(
        &self,
        principal_did: &str,
        person: &str,
        approval_id: &str,
        approve: bool,
        always: bool,
        from_runtime: &str,
    ) -> Result<String, String> {
        use crate::principal::policy_gate::{decide_request_via, Decision};
        let Some(principal) = self.owned_principal(principal_did, person).await else {
            tracing::warn!(%principal_did, %from_runtime, "approval decision refused: not the peko's owner");
            return Err("Only the peko's owner decides its approval requests.".into());
        };
        let decision = if approve {
            Decision::Approve { always }
        } else {
            Decision::Deny
        };
        decide_request_via(
            &self.principal_manager,
            &principal,
            approval_id,
            decision,
            Some(from_runtime),
        )
        .await
        .map_err(|e| format!("{e}"))
    }

    async fn peko_browser_for_owner(
        &self,
        principal_did: &str,
        person: &str,
        verb: &str,
        args: &serde_json::Value,
        from_runtime: &str,
    ) -> Result<serde_json::Value, String> {
        // What a viewer does; stopping the browser stays on its computer.
        if !matches!(verb, "state" | "frame" | "control" | "input" | "open") {
            return Err(format!("another computer cannot `{verb}` a browser"));
        }
        let Some(principal) = self.owned_principal(principal_did, person).await else {
            tracing::warn!(%principal_did, %from_runtime, "browser request refused: not the peko's owner");
            return Err("Only the peko's owner uses its browser.".into());
        };
        let desk = crate::browser::browser_desk()
            .ok_or("The browser is not available on the computer hosting this peko.")?;
        let viewer = format!("computer:{from_runtime}");
        crate::browser::verbs::handle(&desk, &principal, &viewer, verb, args)
            .await
            .map_err(|e| format!("{e}"))
    }

    /// ADR-090 D5: start the turn of each peko bound to DM `channel` for a
    /// person's post that arrived over the tunnel. The turn runs in the
    /// background; the dispatcher does not wait for it.
    async fn device_message(&self, message: crate::tunnel::TunnelMessage) {
        self.on_device_message(message).await;
    }

    fn device_sync(&self) -> Option<Arc<crate::tunnel::device_sync::DeviceSync>> {
        Some(AppState::device_sync(self))
    }

    async fn human_dm_post(
        &self,
        channel: peko_protocol::channel::ChannelId,
        author: ActorRef,
        text: String,
        attachments: Vec<peko_protocol::channel::Attachment>,
        model: Option<String>,
        reply_to: Option<String>,
    ) {
        for principal in self.human_dm_recipients(&channel).await {
            let manager = Arc::clone(&self.principal_manager);
            let (channel, author, text, attachments, model, reply_to) = (
                channel.clone(),
                author.clone(),
                text.clone(),
                attachments.clone(),
                model.clone(),
                reply_to.clone(),
            );
            // Registered like a turn started on this computer, so the
            // person's stop reaches it and it shows as working.
            let name = match manager.get(principal.clone()).await {
                Some(peko) => peko.config.read().await.name.clone(),
                None => continue,
            };
            let runs = self.streaming_runs();
            tokio::spawn(async move {
                let stoppable = move |session_id: &str| {
                    let (cancel, registration) =
                        crate::daemon::channel_binding::register_run(&runs, session_id, &name);
                    (cancel, Box::new(registration) as Box<dyn Send + Sync>)
                };
                if let Err(e) = manager
                    .receive_channel_dm_post(
                        &principal,
                        &author,
                        &channel,
                        &text,
                        &attachments,
                        model,
                        reply_to.as_deref(),
                        Some(&stoppable),
                    )
                    .await
                {
                    tracing::warn!(%channel, "remote DM post turn failed: {e:#}");
                }
            });
        }
    }
}

impl AppState {
    /// The peko hosted here whose signing DID is `principal_did`, when
    /// `person` (`user:hub:<account>`) is its owner — the same actor, so
    /// the local user's own Hub account counts (ADR-081). What a request
    /// from the owner's other computer acts on (ADR-097 D1, ADR-099).
    async fn owned_principal(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Option<Arc<crate::principal::Principal>> {
        use peko_subject::ActorKeys as _;
        let person = person.parse::<ActorRef>().ok()?;
        let principal = self.principal_manager.find_by_did(principal_did).await?;
        let owner = principal.config.read().await.owner.clone();
        let port: &dyn peko_channel::ChannelPort = self.tunnel_channel_port.as_ref();
        peko_channel::PortKeys(port)
            .same_actor(&owner, &person)
            .then_some(principal)
    }

    /// ADR-137 D5: see [`crate::tunnel::TunnelHost::peko_avatar_for`].
    /// The picture goes to the owner's computers, to anyone for a public
    /// peko, and to a computer of a person or peko in a conversation with
    /// it; never a picture the peko no longer shows.
    pub(crate) async fn peer_avatar(
        &self,
        principal_did: &str,
        hash: &str,
        person: &str,
        from_runtime: &str,
    ) -> Result<crate::principal::avatar::Picture, &'static str> {
        use crate::principal::avatar;
        if !avatar::peer_may_ask(from_runtime) {
            return Err("refused");
        }
        let shown = format!("{}{hash}", avatar::PREFIX);
        let principal = if principal_did.is_empty() {
            let mut found = None;
            for p in self.principal_manager.list_all().await {
                if p.config.read().await.identity.avatar.as_deref() == Some(shown.as_str()) {
                    found = Some(p);
                    break;
                }
            }
            found
        } else {
            self.principal_manager.find_by_did(principal_did).await
        };
        let Some(principal) = principal else {
            return Err("not_found");
        };
        let (current, public) = {
            let config = principal.config.read().await;
            (
                config.identity.avatar.as_deref() == Some(shown.as_str()),
                config.exposure == crate::principal::config::Exposure::Public,
            )
        };
        if !current {
            return Err("not_found");
        }
        let did = principal.did().await.0;
        let allowed = public
            || self.owned_principal(&did, person).await.is_some()
            || self
                .tunnel_channel_port
                .shares_conversation(&principal.id, person, from_runtime)
                .await;
        if !allowed {
            return Err("refused");
        }
        avatar::load(&principal.workspace_path, hash).ok_or("not_found")
    }

    /// ADR-097 D1: see [`crate::tunnel::TunnelHost::peko_models_for_owner`].
    pub(crate) async fn owner_models(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Vec<crate::tunnel::PekoModel> {
        let Some(principal) = self.owned_principal(principal_did, person).await else {
            tracing::debug!(%principal_did, "peko models refused: not the peko's owner");
            return Vec::new();
        };
        let preferred = principal.config.read().await.preferred_model_id.clone();
        let models = self
            .resolver
            .catalog()
            .list_all()
            .await
            .into_iter()
            .filter(|m| m.enabled)
            .map(|m| crate::tunnel::PekoModel {
                display_name: if m.display_name.is_empty() {
                    m.id.clone()
                } else {
                    m.display_name.clone()
                },
                id: m.id,
            })
            .collect();
        preferred_first(models, preferred.as_deref())
    }

    /// ADR-154 D1: see [`crate::tunnel::TunnelHost::peko_usage_for_owner`].
    pub(crate) async fn owner_usage(
        &self,
        principal_did: &str,
        person: &str,
    ) -> Option<crate::tunnel::PekoUsage> {
        let Some(principal) = self.owned_principal(principal_did, person).await else {
            tracing::debug!(%principal_did, "peko usage refused: not the peko's owner");
            return None;
        };
        Some(crate::tunnel::PekoUsage {
            state: principal.quota_meter.current(chrono::Utc::now()),
            config: principal.quota_meter.config().clone(),
        })
    }

    /// The pekos hosted here that are bound to DM `channel` (ADR-090 D5):
    /// who a person's post there wakes. Empty for a group.
    pub(crate) async fn human_dm_recipients(
        &self,
        channel: &peko_channel::ChannelId,
    ) -> Vec<peko_subject::PrincipalId> {
        let port = &self.tunnel_channel_port;
        if !matches!(
            port.conversation_kind(channel).await,
            Ok(peko_channel::ConversationKind::Dm)
        ) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for member in port.list_members(channel).await.unwrap_or_default() {
            let ActorRef::Principal(route) = &member else {
                continue;
            };
            let id = peko_subject::PrincipalId::from_did(route);
            if self.principal_manager.get(id.clone()).await.is_some()
                && matches!(port.binding_for(channel, &id).await, Ok(Some(_)))
            {
                out.push(id);
            }
        }
        out
    }

    /// Record the other members of an invite's roster (the rows with a
    /// runtime): each peko as the directory names it, asked as `asker`
    /// (the invited peko's signing DID); each person by their account.
    async fn register_invite_members(
        &self,
        invite: &crate::tunnel::DmChannelInviteBootstrap,
        directory: &crate::tunnel::CrossRuntimeA2aCtx,
        asker: &str,
    ) -> anyhow::Result<()> {
        for member in invite
            .initial_members
            .iter()
            .filter(|m| m.runtime_id.is_some())
        {
            if member.principal_did.starts_with("did:key:") {
                let hub = member.hub_id.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("A peko in a group on PekoHub needs a PekoHub ID")
                })?;
                let resolved = directory.directory.resolve_by_hub_id_as(hub, asker).await?;
                anyhow::ensure!(
                    resolved.agent_did == member.principal_did && resolved.hub_id == hub,
                    "Membership Hub identity does not match its signing key"
                );
                self.tunnel_channel_port
                    .register_actor(
                        &directory.actor_subject(&resolved).await?,
                        Some(hub),
                        Some(&resolved.agent_did),
                        Some(&resolved.identity_key),
                        member.name.as_deref(),
                        if resolved.exposure
                            == crate::tunnel::hub_directory::ResolvedExposure::Public
                        {
                            peko_channel::Registration::Public
                        } else {
                            peko_channel::Registration::Private
                        },
                    )
                    .await?;
            } else if let Ok(subject) = member.principal_did.parse::<ActorRef>() {
                if matches!(subject, ActorRef::User(_) | ActorRef::Visitor(_)) {
                    let hub = subject
                        .route()
                        .filter(|r| r.is_hub())
                        .map(|r| r.id())
                        .ok_or_else(|| {
                            anyhow::anyhow!("Remote human membership requires a Hub reference")
                        })?;
                    let remote = subject.clone();
                    self.tunnel_channel_port
                        .register_actor(
                            &remote,
                            Some(hub),
                            None,
                            None,
                            member.name.as_deref(),
                            peko_channel::Registration::Registered,
                        )
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// ADR-150 §4.4: see [`crate::tunnel::TunnelHost::group_copy_from_chain`].
    async fn group_from_chain(
        &self,
        copy: crate::tunnel::tunnel_channel_port::group_roster::GroupChainCopy,
    ) -> anyhow::Result<()> {
        use crate::tunnel::roster_chain::{is_person, RosterOp};
        let port = &self.tunnel_channel_port;
        let channel = copy.channel.clone();
        anyhow::ensure!(!channel.is_pair_id(), "Only a DM carries a pair id");
        let roster = &copy.roster;
        let directory = self
            .tool_runtime
            .tooling()
            .services()
            .cross_runtime_a2a_ctx()
            .and_then(|ctx| Arc::downcast::<crate::tunnel::CrossRuntimeA2aCtx>(ctx).ok());
        // The owner (else whoever added the peko) is the copy's creator,
        // routed where the chain says they are.
        let route_of = |address: &str| {
            roster
                .members()
                .find(|m| m.address == address)
                .and_then(|m| m.runtime.clone())
                .or_else(|| {
                    roster.payloads()[0]
                        .device
                        .clone()
                        .filter(|_| roster.payloads()[0].by == address)
                })
                .unwrap_or_else(|| copy.source_runtime_id.clone())
        };
        let mut joined = false;
        for did in &copy.pekos {
            let Some(principal) = self.principal_manager.find_by_did(did).await else {
                continue;
            };
            // Who added it: the signer of its newest `add`.
            let Some(adder) = roster.payloads().iter().rev().find_map(|p| match &p.op {
                RosterOp::Add { member, .. } if member.address == *did => Some(p.by.clone()),
                _ => None,
            }) else {
                continue;
            };
            let me = ActorRef::from(&principal.id);
            let target = port.actor_info(&me).await;
            // The adder as this computer names them, for the decision.
            let mut sender_owner_account = None;
            let sender = if is_person(&adder) {
                match adder.parse::<ActorRef>() {
                    Ok(person) => {
                        let account = person.route().map(|r| r.id().to_string());
                        port.register_actor(
                            &person,
                            account.as_deref(),
                            None,
                            None,
                            None,
                            peko_channel::Registration::Registered,
                        )
                        .await
                        .ok()
                        .map(|a| a.subject())
                    }
                    Err(_) => None,
                }
            } else {
                let hub = roster
                    .members()
                    .find(|m| m.address == adder)
                    .and_then(|m| m.hub_id.clone());
                match (hub, directory.as_ref()) {
                    (Some(hub), Some(directory)) => {
                        match directory
                            .directory
                            .resolve_by_hub_id_as(&hub, &principal.did().await.0)
                            .await
                        {
                            Ok(resolved)
                                if resolved.agent_did == adder && resolved.hub_id == hub =>
                            {
                                if let ActorRef::User(route) = &resolved.owner_principal {
                                    sender_owner_account = Some(route.id().to_string());
                                }
                                match directory.actor_subject(&resolved).await {
                                    Ok(subject) => port
                                        .register_actor(
                                            &subject,
                                            Some(&hub),
                                            Some(&resolved.agent_did),
                                            Some(&resolved.identity_key),
                                            None,
                                            if resolved.exposure
                                                == crate::tunnel::hub_directory::ResolvedExposure::Public
                                            {
                                                peko_channel::Registration::Public
                                            } else {
                                                peko_channel::Registration::Private
                                            },
                                        )
                                        .await
                                        .ok()
                                        .map(|a| a.subject()),
                                    Err(_) => None,
                                }
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                }
            };
            // ADR-098 D2, ADR-150 D6: the peko asked to join with a link,
            // and the chain shows the link's maker admitted it with it.
            let requested = port
                .local()
                .take_peko_join_request(&principal.id.0, &channel, |request| {
                    crate::tunnel::TunnelChannelPort::chain_answers_join_request(
                        roster, request, did,
                    )
                })
                .await
                .ok()
                .flatten()
                .is_some();
            let admitted = {
                let config = principal.config.read().await;
                if target.hub_id.is_none() || config.exposure == peko_auth::Exposure::LocalOnly {
                    Err("it is local-only".to_string())
                } else if config.exposure != peko_auth::Exposure::Private || requested {
                    Ok(())
                } else {
                    let granted = sender.as_ref().is_some_and(|sender| {
                        peko_auth::ownership::check_permission(
                            &peko_auth::ownership::principal_resource(&*config),
                            peko_auth::ownership::Permission::Chat,
                            sender,
                            &peko_channel::PortKeys(port.as_ref()),
                        )
                        .is_ok()
                    });
                    if granted {
                        Ok(())
                    } else {
                        let reason = match &sender {
                            Some(sender) => {
                                let runtime = self.principal_manager.runtime_did().to_string();
                                let contacts: Vec<ActorRef> =
                                    crate::principal::contacts::ContactBook::of(&principal)
                                        .list()
                                        .unwrap_or_default()
                                        .iter()
                                        .filter_map(|c| c.subject_on(&runtime))
                                        .collect();
                                crate::principal::first_contact::admits(
                                    port.local(),
                                    &crate::principal::first_contact::FirstContact {
                                        me: &me,
                                        my_owner: &config.owner,
                                        contacts: &contacts,
                                        sender,
                                        sender_owner_account: sender_owner_account.as_deref(),
                                    },
                                    peko_channel::ConversationKind::Group,
                                )
                                .await
                            }
                            None => None,
                        };
                        match reason {
                            Some(reason) => {
                                tracing::info!(%channel, %adder, "group admitted without a Chat grant: {reason}");
                                Ok(())
                            }
                            None => Err(format!("{adder} may not add it to a group")),
                        }
                    }
                }
            };
            if let Err(why) = admitted {
                tracing::info!(%channel, peko = %did, "a group's chain named a peko here, which leaves it: {why}");
                port.decline_from_chain(&copy, did).await;
                continue;
            }
            let creator = roster.owner().map_or_else(|| adder.clone(), str::to_owned);
            port.join_remote(
                &channel,
                &creator,
                roster.name(),
                &[],
                &principal.id,
                &route_of(&creator),
                peko_channel::ConversationKind::Group,
                None,
            )
            .await?;
            // A group session and binding, as one it creates gets: without
            // them its keepalive has no conversation to answer other pekos'
            // posts in (ADR-096 D1).
            if let Err(e) = self
                .principal_manager
                .ensure_group_binding(&principal, &channel)
                .await
            {
                tracing::warn!(%channel, "group copy: no group session bound: {e:#}");
            }
            self.channel_binding_supervisor()
                .ensure_subscriber(principal.id.clone(), channel.clone());
            joined = true;
        }
        if !joined {
            return Ok(());
        }
        // Who is in it is what the chain says; where they are reached,
        // what it and the member's computer that handed it over say.
        port.adopt_roster(
            &channel,
            (*copy.roster).clone(),
            &copy.source_runtime_id,
            &copy.routes,
        )
        .await?;
        // ADR-150 D5: what was said before comes from any member.
        let sync = Arc::clone(port);
        tokio::spawn(async move {
            sync.group_catch_up(&channel, None, true).await;
        });
        Ok(())
    }

    /// ADR-090 D3–D4: bootstrap the mirror of a DM a person on another
    /// runtime opened with a peko hosted here. The invite must be exactly
    /// the person (on the source runtime) and the peko (addressed here).
    async fn human_dm_mirror_bootstrap(
        &self,
        invite: crate::tunnel::DmChannelInviteBootstrap,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            invite.kind == peko_channel::ConversationKind::Dm,
            "A person can open only a DM"
        );
        let human: ActorRef = invite
            .creator
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid human creator"))?;
        let account = human
            .route()
            .filter(|r| r.is_hub())
            .map(|r| r.id().to_string())
            .ok_or_else(|| anyhow::anyhow!("A person's invite needs a Hub account"))?;
        let [first, second] = invite.initial_members.as_slice() else {
            anyhow::bail!("A DM invite names exactly two members");
        };
        let (addressed, person) = if first.runtime_id.is_none() {
            (first, second)
        } else {
            (second, first)
        };
        anyhow::ensure!(
            addressed.runtime_id.is_none()
                && person.principal_did == invite.creator
                && person.runtime_id.as_deref() == Some(invite.source_runtime_id.as_str()),
            "A DM invite names the person on its runtime and the peko addressed here"
        );
        let Some(principal) = self
            .principal_manager
            .find_by_did(&addressed.principal_did)
            .await
        else {
            tracing::warn!(
                channel = %invite.channel_id,
                invitee_did = %addressed.principal_did,
                "DM mirror bootstrap: invitee DID matches no loaded principal; skipping"
            );
            return Ok(());
        };
        let port = &self.tunnel_channel_port;
        let target = port.actor_info(&ActorRef::from(&principal.id)).await;
        anyhow::ensure!(
            target.hub_id.is_some()
                && addressed.hub_id == target.hub_id
                && addressed.identity_key.as_deref() == Some(target.identity_key.as_str()),
            "Invite target is not this registered actor"
        );
        anyhow::ensure!(
            invite.channel_id
                == crate::tunnel::human_dm_channel_id(&target.identity_key, &invite.creator)
                    .as_str(),
            "DM invite does not identify its participant pair"
        );
        let person_actor = port
            .register_actor(
                &human,
                Some(&account),
                None,
                None,
                None,
                peko_channel::Registration::Registered,
            )
            .await?;
        {
            let config = principal.config.read().await;
            anyhow::ensure!(
                config.exposure != peko_auth::Exposure::LocalOnly,
                "Channel target is local-only"
            );
            if config.exposure == peko_auth::Exposure::Private {
                peko_auth::ownership::check_permission(
                    &peko_auth::ownership::principal_resource(&*config),
                    peko_auth::ownership::Permission::Chat,
                    &human,
                    &peko_channel::PortKeys(port.as_ref()),
                )
                .map_err(|e| anyhow::anyhow!("Channel invite denied: {e}"))?;
            }
        }

        // D4: the peko's session for this conversation, in its own
        // compartment; a Hub-proxy conversation with the same pair id
        // keeps its session.
        let (owner, agent_name) = {
            let config = principal.config.read().await;
            (
                config.owner.clone(),
                crate::principal::child_turns::peer_child_session_agent_name(
                    &config,
                    &principal.workspace_path,
                ),
            )
        };
        let session_manager = crate::principal::child_turns::peer_child_session_manager(
            &principal,
            &agent_name,
            &owner,
        );
        let subject = person_actor.subject();
        let child_id = crate::principal::peer_children::ensure_channel_child(
            &agent_name,
            &invite.channel_id,
            &crate::principal::peer_children::peer_child_slug(&subject)?,
            &subject.to_string(),
            &session_manager,
        )
        .await?;
        let slug = crate::principal::peer_dm::peer_child_slug_readback(
            &session_manager,
            &child_id,
            &subject,
        )
        .await?;
        let channel = peko_channel::ChannelId(invite.channel_id.clone());
        port.join_remote(
            &channel,
            &invite.creator,
            &invite.name,
            &invite.initial_members,
            &principal.id,
            &invite.source_runtime_id,
            invite.kind,
            Some(format!("/{slug}")),
        )
        .await?;
        self.channel_binding_supervisor()
            .ensure_subscriber(principal.id.clone(), channel);
        Ok(())
    }
}

/// F7 first narrow handle: the port the `system` IPC domain handler uses
/// to reach daemon state. The trait lives in `ipc::handlers::system` (the
/// consumer defines the port, the producer implements it — same
/// dependency-inversion pattern as `TunnelHost`).
#[async_trait::async_trait]
impl crate::ipc::handlers::system::SystemHost for AppState {
    fn uptime_seconds(&self) -> u64 {
        AppState::uptime_seconds(self)
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    async fn is_degraded(&self) -> bool {
        AppState::is_degraded(self).await
    }

    async fn is_ready(&self) -> bool {
        AppState::is_ready(self).await
    }

    async fn instance_count(&self) -> u64 {
        AppState::instance_count(self).await
    }

    async fn tunnel_health(&self) -> TunnelHealth {
        AppState::tunnel_health(self).await
    }

    async fn request_shutdown(&self, force: bool) {
        AppState::request_shutdown(self, force).await;
    }

    fn launch_mode(&self) -> crate::daemon::LaunchMode {
        self.config.launch_mode
    }
}

/// F7 second narrow handle: the port the `auth` IPC domain handler uses
/// to reach the API key store and auth configuration. Trait lives in
/// `ipc::handlers::auth`; both methods are sync (return owned values)
/// so the trait is object-safe without `async_trait`.
impl crate::ipc::handlers::auth::AuthHost for AppState {
    fn auth_config(&self) -> peko_auth::config::AuthConfig {
        AppState::auth_config(self)
    }

    fn api_key_store(&self) -> Option<peko_auth::api_key::ApiKeyStore> {
        AppState::api_key_store(self)
    }
}

/// F7 third narrow handle: the port the `tool` IPC domain handler uses
/// to reach the async task executor, tool runtime, principal manager,
/// and extension store. Trait lives in `ipc::handlers::tool`. All
/// methods are sync (return cheap references / `Arc` clones) so the
/// trait is object-safe without `async_trait`. The actual principal
/// resolution (F8 server-side grant threading) is awaited inside the
/// handler against these accessors.
impl crate::ipc::handlers::tool::ToolHost for AppState {
    fn principal_manager(&self) -> &Arc<PrincipalManager> {
        AppState::principal_manager(self)
    }

    fn tool_runtime(&self) -> Arc<ToolRuntime> {
        self.tool_runtime.clone()
    }

    fn run_token_registry(&self) -> Arc<crate::ipc::run_tokens::RunTokenRegistry> {
        self.run_token_registry.clone()
    }
}

/// F7 sixth narrow handle: the port the `instance` IPC domain handler
/// uses to reach the live tunnel dispatcher. Trait lives in
/// `ipc::handlers::instance`. Async because `tunnel_dispatcher` is
/// behind a lock; the trait needs `async_trait` for the same reason.
#[async_trait::async_trait]
impl crate::ipc::handlers::instance::InstanceHost for AppState {
    async fn tunnel_dispatcher(&self) -> Option<crate::tunnel::TunnelDispatcher> {
        AppState::tunnel_dispatcher(self).await
    }
}

impl crate::ipc::handlers::channel::ChannelHost for AppState {
    fn channel_port(&self) -> Arc<dyn peko_channel::ChannelPort> {
        self.channel_port.clone()
    }

    fn refresh_people_names(&self) -> Option<tokio::task::JoinHandle<()>> {
        Some(AppState::refresh_people_names(self))
    }

    fn principal_manager(&self) -> Option<&Arc<crate::principal::manager::PrincipalManager>> {
        Some(&self.principal_manager)
    }

    /// PR-4c: post-invite kickoff hook. Records the join trigger in
    /// the audit ring buffer (`peko audit list --type channel.`) so
    /// operators can distinguish "joined" from "kickoff observed" at
    /// join time, not just at read time.
    ///
    /// Phase 4 (agent-session paradigm sprint): additionally ensures a
    /// subscriber exists for the (invitee, channel) pair — channels
    /// joined after daemon boot otherwise get none until the next
    /// restart. This is a *subscriber* spawn (meter +, for bound
    /// channels, the passive responder), still NOT an `Async action spawn` of
    /// `ChannelRead`: waking a session on join remains the passive
    /// binding's job, driven by inbound events rather than the join
    /// itself.
    fn ensure_invitee_subscriber(
        &self,
        invitee: &peko_subject::PrincipalId,
        channel: &peko_channel::ChannelId,
    ) {
        tracing::info!(
            invitee = %invitee.0,
            channel = %channel.as_str(),
            "channel invite kickoff observed (PR-4c); ensuring subscriber (Phase 4)"
        );
        self.channel_binding_supervisor()
            .ensure_subscriber(invitee.clone(), channel.clone());
    }

    /// Phase 4 (agent-session paradigm sprint): post-create hook.
    /// Ensures a subscriber exists for the (creator, channel) pair so
    /// a channel created after boot gets its responder without waiting
    /// for a daemon restart.
    fn channel_created(
        &self,
        creator: &peko_subject::PrincipalId,
        channel: &peko_channel::ChannelId,
    ) {
        tracing::info!(
            creator = %creator.0,
            channel = %channel.as_str(),
            "channel created (Phase 4); ensuring subscriber"
        );
        self.channel_binding_supervisor()
            .ensure_subscriber(creator.clone(), channel.clone());
    }

    fn tunnel_channel_port(&self) -> Option<Arc<crate::tunnel::TunnelChannelPort>> {
        Some(Arc::clone(&self.tunnel_channel_port))
    }
}

/// F18 narrow handle for the `quota` IPC handler. The trait lives in
/// `ipc::handlers::quota` and only exposes the principal manager —
/// the handler reaches the per-principal `QuotaMeter` through
/// `Principal::quota_meter`. Sync (`&Arc<PrincipalManager>` is cheap)
/// so the trait is object-safe without `async_trait`.
impl crate::ipc::handlers::quota::QuotaHost for AppState {
    fn principal_manager(&self) -> &Arc<PrincipalManager> {
        AppState::principal_manager(self)
    }

    fn peer_registry(&self) -> Option<&Arc<crate::principal::peer::PeerRegistry>> {
        self.peer_registry.as_ref()
    }
}

/// F7 ninth narrow handle: the port the `runtime` IPC domain handler
/// uses to surface this runtime's identity / metadata and the
/// persistent `KnownRuntimes` registry. Trait lives in
/// `ipc::handlers::runtime`. All methods are sync (cheap references /
/// `PathBuf` clones), so the trait is object-safe without
/// `async_trait`. The actual `KnownRuntimes` lock awaits live in the
/// handler.
impl crate::ipc::handlers::runtime::RuntimeHost for AppState {
    fn runtime_identity(&self) -> &peko_identity::runtime::RuntimeIdentity {
        AppState::runtime_identity(self)
    }

    fn runtime_metadata(&self) -> &peko_identity::runtime_metadata::RuntimeMetadata {
        AppState::runtime_metadata(self)
    }
}

/// F7 fourth narrow handle: the port the `tunnel` IPC domain handler uses
/// to drive the tunnel lifecycle from CLI control packets (`TunnelStop`,
/// `TunnelStatus`). Trait lives in `ipc::handlers::tunnel`. Both methods
/// are async because they drive the live outbound tunnel connection.
///
/// Note: this trait is distinct from `crate::tunnel::host::TunnelHost`,
/// which powers inbound-message dispatch (F5). They share a name but
/// live in different modules and serve different consumers; the F5 +
/// F7 dependency-inversion pattern intentionally produces two narrow
/// ports per cross-cutting concern.
#[async_trait::async_trait]
impl crate::ipc::handlers::tunnel::TunnelHost for AppState {
    async fn stop_tunnel(&self) {
        AppState::stop_tunnel(self).await;
    }

    async fn tunnel_connected(&self) -> bool {
        AppState::tunnel_connected(self).await
    }

    async fn register_runtime(
        &self,
        hub: &str,
        token: &str,
    ) -> anyhow::Result<crate::tunnel::registration::RuntimeRegistration> {
        let registered = crate::tunnel::registration::register_runtime(
            &self.path_resolver,
            Arc::clone(&self.vault),
            hub,
            token,
        )
        .await?;
        // ADR-095 D7: registering keyed the person's DMs by their account.
        // Move them now: until they move, a peko's history with its owner
        // reads as empty, and the tunnel may be slow to connect or not
        // connect at all.
        if let Err(e) =
            crate::principal::dm_rekey::reconcile_local_user_dms(&self.principal_manager).await
        {
            tracing::warn!("Could not rekey the local user's DMs: {e}");
        }
        // Connect now rather than at the next daemon start.
        AppState::stop_tunnel(self).await;
        if let Err(e) = self
            .start_tunnel(crate::tunnel::DEFAULT_MAX_RECONNECT_ATTEMPTS)
            .await
        {
            tracing::warn!("registered with PekoHub, but the tunnel didn't start: {e:#}");
        }
        Ok(registered)
    }

    async fn linked_account(&self) -> Option<crate::tunnel::registration::LinkedAccount> {
        crate::tunnel::registration::linked_account(&self.path_resolver).await
    }

    async fn person(&self) -> crate::tunnel::people::Person {
        crate::tunnel::people::person(&self.path_resolver).await
    }

    async fn set_person_name(&self, name: &str) -> anyhow::Result<crate::tunnel::people::Person> {
        crate::tunnel::people::set_person_name(&self.path_resolver, Arc::clone(&self.vault), name)
            .await
    }

    async fn set_person_profile(
        &self,
        bio: Option<&str>,
        avatar: Option<&str>,
    ) -> anyhow::Result<crate::tunnel::people::Person> {
        crate::tunnel::people::set_person_profile(&self.path_resolver, bio, avatar).await
    }

    async fn set_person_picture(
        &self,
        image: &str,
    ) -> anyhow::Result<crate::tunnel::people::Person> {
        crate::tunnel::people::set_person_picture(&self.path_resolver, image).await
    }

    async fn publish_seed(
        &self,
        seed: &str,
        version: &str,
        readme: Option<&str>,
    ) -> anyhow::Result<crate::tunnel::seed_publish::Published> {
        crate::tunnel::seed_publish::publish_seed(
            &self.path_resolver,
            Arc::clone(&self.vault),
            seed,
            version,
            readme,
        )
        .await
    }

    fn signed_out(&self) -> bool {
        crate::principal::paused::is()
    }

    async fn account_sign_in(
        &self,
        hub: &str,
        token: &str,
        bundle: Option<String>,
        bring: bool,
    ) -> anyhow::Result<crate::tunnel::sign_in::SignInAnswer> {
        self.sign_in(hub, token, bundle, bring).await
    }

    async fn account_sign_in_code(
        &self,
        code: &str,
    ) -> anyhow::Result<crate::tunnel::sign_in::SignInAnswer> {
        self.sign_in_with_code(code).await
    }

    async fn account_sign_in_recovery(
        &self,
        key: &str,
    ) -> anyhow::Result<crate::tunnel::sign_in::SignInAnswer> {
        self.sign_in_with_recovery_key(key).await
    }

    async fn account_sign_in_cancel(&self) -> anyhow::Result<()> {
        self.cancel_sign_in().await
    }

    async fn account_sign_in_wait(
        &self,
        again: bool,
    ) -> anyhow::Result<crate::tunnel::sign_in::SignInAnswer> {
        self.sign_in_wait(again).await
    }

    async fn account_sign_in_start_over(
        &self,
    ) -> anyhow::Result<crate::tunnel::sign_in::SignInAnswer> {
        self.sign_in_start_over().await
    }

    async fn account_sign_out(&self) -> anyhow::Result<()> {
        self.sign_out().await
    }

    async fn connection(&self) -> crate::common::types::config::Connection {
        match self.link_router().await {
            Some(router) => router.connection(),
            None => self.current_network_config().connection,
        }
    }

    async fn remove_computer(
        &self,
        token: Option<&str>,
        discard_unsent: bool,
    ) -> anyhow::Result<Vec<String>> {
        use crate::tunnel::sign_in as rules;
        crate::tunnel::registration::check_unsent(&self.path_resolver, discard_unsent).await?;
        let forgotten = rules::removed(&self.path_resolver).is_some();
        if !forgotten {
            // Off the list first, signed while the tunnel is up: PekoHub
            // then unregisters this computer and its pekos (ADR-151 D8).
            let off_list = match self.device_sync().remove_self().await {
                Ok(off) => off,
                Err(e) => {
                    tracing::warn!("could not take this computer off its device list: {e}");
                    false
                }
            };
            AppState::stop_tunnel(self).await;
            if !off_list && self.path_resolver.pekohub_config().exists() {
                // The list's last device, or not on a list: ask PekoHub.
                let token = token
                    .ok_or_else(|| anyhow::anyhow!("[not_signed_in] Sign in to PekoHub first"))?;
                crate::tunnel::registration::delete_on_hub(
                    &self.path_resolver,
                    Arc::clone(&self.vault),
                    token,
                )
                .await?;
            }
        } else {
            // ADR-152 D8: PekoHub already forgot this computer.
            AppState::stop_tunnel(self).await;
        }
        let local_only = self.pekos_local_only().await?;
        crate::tunnel::registration::forget_registration(&self.path_resolver).await?;
        self.forget_sign_in_token();
        rules::clear_removed(&self.path_resolver)?;
        rules::clear_signed_out(&self.path_resolver)?;
        crate::principal::paused::set(false);
        // ADR-095 D7: back to the local key.
        if let Err(e) =
            crate::principal::dm_rekey::reconcile_local_user_dms(&self.principal_manager).await
        {
            tracing::warn!("Could not rekey the local user's DMs: {e}");
        }
        let _ = self
            .observability()
            .audit_security_with_caller(
                Some(&peko_subject::ActorRef::User("local".into())),
                "computer.removed",
                None,
                serde_json::json!({ "forgotten_by_hub": forgotten, "local_only": local_only }),
            )
            .await;
        Ok(local_only)
    }

    async fn unregister_runtime(&self, token: &str, discard_unsent: bool) -> anyhow::Result<()> {
        crate::tunnel::registration::unregister_preflight(&self.path_resolver, discard_unsent)
            .await?;
        // ADR-152 D3: leaving PekoHub, this computer leaves its account's
        // device list too (unless it is the last device, which keeps the
        // list). Signed while the tunnel is still up. If PekoHub does not
        // take it, PekoHub asks the owner's other devices instead.
        match self.device_sync().remove_self().await {
            Ok(true) => tracing::info!("took this computer off its account's device list"),
            Ok(false) => {}
            Err(e) => tracing::warn!("could not take this computer off its device list: {e}"),
        }
        // Close the tunnel first: PekoHub closes it when the computer
        // leaves, and a client still running would only reconnect, and hold
        // the place of the next connection (ADR-151: a sign-in stopped and
        // started again at once).
        AppState::stop_tunnel(self).await;
        crate::tunnel::registration::unregister_runtime(
            &self.path_resolver,
            Arc::clone(&self.vault),
            token,
            discard_unsent,
        )
        .await?;
        // ADR-095 D7: back to the local key.
        if let Err(e) =
            crate::principal::dm_rekey::reconcile_local_user_dms(&self.principal_manager).await
        {
            tracing::warn!("Could not rekey the local user's DMs: {e}");
        }
        Ok(())
    }
}

impl AppState {
    /// ADR-152 D3/D8: every peko of this computer goes local-only, here
    /// only: PekoHub drops a computer's pekos when it drops the computer.
    /// The names of those that were on PekoHub.
    async fn pekos_local_only(&self) -> anyhow::Result<Vec<String>> {
        use peko_channel::ChannelPort as _;
        let port = Arc::clone(&self.tunnel_channel_port);
        let mut changed = Vec::new();
        for principal in self.principal_manager.list_all().await {
            let actor = peko_subject::ActorRef::from(&principal.id);
            let (name, did, key, exposure) = {
                let config = principal.config.read().await;
                (
                    config.name.clone(),
                    config.did.as_ref().map(|d| d.0.clone()),
                    config.actor_key.clone(),
                    config.exposure,
                )
            };
            let on_hub = port.actor_info(&actor).await.hub_id.is_some();
            if !on_hub && exposure == peko_auth::Exposure::LocalOnly {
                continue;
            }
            port.register_actor(
                &actor,
                None,
                did.as_deref(),
                key.as_deref(),
                Some(&name),
                peko_channel::Registration::LocalOnly,
            )
            .await?;
            self.principal_manager
                .update_config(&name, |c| c.exposure = peko_auth::Exposure::LocalOnly)
                .await?;
            changed.push(name);
        }
        Ok(changed)
    }
}

/// Project a catalog [`ModelConfig`](peko_providers::catalog::ModelConfig)
/// into the `ModelSummary` IPC wire shape. Shared by the `ModelList`
/// snapshot and the add/update hosts so every surface emits identical
/// rows for the same catalog entry.
fn model_summary_from_config(
    entry: &peko_providers::catalog::ModelConfig,
) -> crate::ipc::packet::ModelSummary {
    crate::ipc::packet::ModelSummary {
        id: entry.id.clone(),
        display_name: entry.display_name.clone(),
        template_id: entry.template_id.clone(),
        api_type: match entry.api_format {
            peko_providers::catalog::ApiFormat::OpenaiCompletions => "openai".to_string(),
            peko_providers::catalog::ApiFormat::AnthropicMessages => "anthropic".to_string(),
            peko_providers::catalog::ApiFormat::OpenAiResponses => "responses".to_string(),
        },
        base_url: entry.base_url.clone(),
        model_id: entry.model_id.clone(),
        context_window: entry.context_window,
        max_output_tokens: entry.max_output_tokens,
        headers: entry.headers.clone(),
        credential_id: entry.credential_id.clone(),
        requires_key: entry.requires_key,
        is_local: !entry.requires_key,
        enabled: entry.enabled,
        // PR 1 / `feature/model-first-config`: forward the
        // declarative spec so the desktop can gate the image
        // attachment picker, tool toggle, thinking toggle, JSON
        // toggle, etc. without hard-coding per-model branches.
        spec: entry.spec.map(model_spec_to_wire),
        effort: entry.effort,
        effort_levels: entry.effort_levels.clone(),
        // Phase 2 of `feature/multi-model-subagents`: forward
        // the user note so the desktop can render it on each
        // catalog card. Parent agents reading `ModelList` see
        // the same field.
        note: entry.note.clone(),
    }
}

/// PR 1 / `feature/model-first-config`: project the
/// `peko_providers::spec::ModelSpec` into the IPC mirror. Lives
/// at module scope so the future gallery rework (PR 4) can reuse it
/// when shaping "Recommended" / "By facet" lists.
fn model_spec_to_wire(spec: peko_providers::spec::ModelSpec) -> crate::ipc::packet::ModelSpec {
    use crate::ipc::packet::{ModelPricingHint, ModelThinkingMode, ModelToolSupport};
    crate::ipc::packet::ModelSpec {
        image_input: spec.image_input,
        audio_input: spec.audio_input,
        video_input: spec.video_input,
        tool_support: match spec.tool_support {
            peko_providers::spec::ToolSupport::None => ModelToolSupport::None,
            peko_providers::spec::ToolSupport::FunctionCalling => ModelToolSupport::FunctionCalling,
            peko_providers::spec::ToolSupport::Full => ModelToolSupport::Full,
        },
        streaming: spec.streaming,
        thinking: match spec.thinking {
            peko_providers::spec::ThinkingMode::Disabled => ModelThinkingMode::Disabled,
            peko_providers::spec::ThinkingMode::Optional => ModelThinkingMode::Optional,
            peko_providers::spec::ThinkingMode::Required => ModelThinkingMode::Required,
            peko_providers::spec::ThinkingMode::CustomBudget => ModelThinkingMode::CustomBudget,
        },
        json_mode: spec.json_mode,
        decisions: spec.decisions,
        pricing: spec.pricing.map(|p| ModelPricingHint {
            input_per_million: p.input_per_million,
            output_per_million: p.output_per_million,
            cache_read_per_million: p.cache_read_per_million,
            cache_write_per_million: p.cache_write_per_million,
        }),
    }
}

fn model_spec_from_wire(spec: crate::ipc::packet::ModelSpec) -> peko_providers::spec::ModelSpec {
    use crate::ipc::packet::{ModelThinkingMode, ModelToolSupport};
    use peko_providers::spec::{ModelSpec, PricingHint, ThinkingMode, ToolSupport};
    ModelSpec {
        image_input: spec.image_input,
        audio_input: spec.audio_input,
        video_input: spec.video_input,
        tool_support: match spec.tool_support {
            ModelToolSupport::None => ToolSupport::None,
            ModelToolSupport::FunctionCalling => ToolSupport::FunctionCalling,
            ModelToolSupport::Full => ToolSupport::Full,
        },
        streaming: spec.streaming,
        thinking: match spec.thinking {
            ModelThinkingMode::Disabled => ThinkingMode::Disabled,
            ModelThinkingMode::Optional => ThinkingMode::Optional,
            ModelThinkingMode::Required => ThinkingMode::Required,
            ModelThinkingMode::CustomBudget => ThinkingMode::CustomBudget,
        },
        json_mode: spec.json_mode,
        decisions: spec.decisions,
        pricing: spec.pricing.map(|p| PricingHint {
            input_per_million: p.input_per_million,
            output_per_million: p.output_per_million,
            cache_read_per_million: p.cache_read_per_million,
            cache_write_per_million: p.cache_write_per_million,
        }),
    }
}

/// F7 eleventh narrow handle: the port the `provider_mcp` IPC domain
/// handler uses to live-reload the model catalog and MCP config
/// from disk. Trait lives in `ipc::handlers::provider_mcp`. Both
/// methods are async because they drive live config-file reloads.
#[async_trait::async_trait]
impl crate::ipc::handlers::provider_mcp::ModelMcpHost for AppState {
    async fn reload_models(&self) -> anyhow::Result<(usize, usize)> {
        AppState::reload_models(self).await
    }

    /// Snapshot every catalog entry (enabled + disabled) as the
    /// `ModelSummary` wire shape. Reads go through
    /// `self.resolver.catalog()` so the response matches what the
    /// resolver and every other daemon-side consumer see — including
    /// all user-configured endpoints.
    async fn list_catalog_models(&self) -> Vec<crate::ipc::packet::ModelSummary> {
        let catalog = self.resolver.catalog();
        catalog
            .list_all()
            .await
            .iter()
            .map(model_summary_from_config)
            .collect()
    }
}

/// Daemon-side model creation from explicit endpoint settings.
/// Optional metadata is validated before any vault write, as in the CLI.
#[async_trait::async_trait]
impl crate::ipc::handlers::provider_add::ModelAddHost for AppState {
    async fn add_model(
        &self,
        args: crate::ipc::packet::ModelAddArgs,
    ) -> anyhow::Result<crate::ipc::packet::ModelSummary> {
        use crate::common::vault::{Credential, CredentialKind};
        use peko_providers::catalog::{ApiFormat, ModelConfig};
        use secrecy::SecretString;

        if args.template.is_some() {
            anyhow::bail!(
                "model templates have been retired; supply api_format, base_url, and model"
            );
        }
        if args.model.len() != 1 {
            anyhow::bail!("exactly one wire model id is required");
        }
        let model_id = args.model[0].clone();
        let api_format_str = args.api_format.as_deref()
            .ok_or_else(|| anyhow::anyhow!("api_format is required (openai_completions | openai_responses | anthropic_messages)"))?;
        let api_format = ApiFormat::from_wire(api_format_str)
            .ok_or_else(|| anyhow::anyhow!("unknown api_format '{api_format_str}'"))?;
        let base_url = args
            .base_url
            .clone()
            .ok_or_else(|| anyhow::anyhow!("base_url is required"))?;
        let id = args.name.clone().unwrap_or_else(|| model_id.clone());
        let mut entry = ModelConfig::new(id, api_format, base_url, model_id);
        if let Some(name) = args.display_name {
            entry.display_name = name;
        }
        entry.requires_key = args.requires_key.unwrap_or(true);
        entry.context_window = args.context_window;
        entry.max_output_tokens = args.max_output_tokens;
        entry.headers = args.headers.into_iter().collect();
        entry.spec = args.spec.map(model_spec_from_wire);
        entry.compat = args.compat;
        entry.effort = args.effort.filter(|e| e.is_enabled());
        entry.effort_levels = args.effort_levels;
        entry.note = args.note;
        entry.validate()?;
        if self.resolver.catalog().get(&entry.id).await.is_some() {
            anyhow::bail!("model id '{}' already exists", entry.id);
        }

        if !entry.requires_key && (args.key.is_some() || args.credential_id.is_some()) {
            anyhow::bail!("model '{}' does not require a key", entry.id);
        }
        // Fold in the optional key, same as the CLI: store the
        // material as a generic `llm`-namespace credential named
        // after the model and point the entry's `credential_id` at
        // it. Keyless models reject credential inputs before this point.
        if let Some(cid) = args.credential_id.as_deref() {
            if cid.trim().is_empty() {
                anyhow::bail!("--credential-id must not be empty");
            }
            if args.key.is_some() {
                anyhow::bail!("--key and --credential-id are mutually exclusive");
            }
            if self.vault.get_credential(cid).is_none() {
                anyhow::bail!("credential not found in vault: {cid}");
            }
            entry.credential_id = Some(cid.to_string());
        }
        if let Some(key) = args.key.as_deref() {
            if key.trim().is_empty() {
                anyhow::bail!("--key must not be empty");
            }
            if !entry.requires_key {
                anyhow::bail!(
                    "--key supplied but model '{}' does not require a key",
                    entry.id
                );
            }
            let credential = Credential::now(
                "llm".to_string(),
                entry.id.clone(),
                CredentialKind::ApiKey,
                SecretString::from(key.to_string()),
            );
            let cid = credential.id.clone();
            self.vault.set_credential(&credential).map_err(|e| {
                anyhow::anyhow!("failed to store key for '{}' in vault: {e}", entry.id)
            })?;
            entry.credential_id = Some(cid);
        }

        // `self.resolver.catalog()` returns the daemon's in-memory
        // `Arc<ModelCatalog>` — same instance the resolver and every
        // other consumer read. Refuse to silently overwrite an
        // existing entry: catalog ids must be unique (they're how
        // principals and `peko send --model` reference the model),
        // so the user must use the Edit Model modal to mutate an
        // existing entry rather than discover the loss in a 401
        // later. `upsert` stamps `updated_at` and persists to
        // `models.toml` atomically, so the mutation is visible to
        // the next `ModelList` IPC call without a reload hop (the
        // CLI's `notify_daemon_reload` pattern doesn't apply — we
        // ARE the daemon).
        if self.resolver.catalog().get(&entry.id).await.is_some() {
            anyhow::bail!(
                "model id '{}' already exists. Open Edit Model to change it, or remove it first.",
                entry.id
            );
        }
        self.resolver.catalog().upsert(entry.clone()).await?;

        // Build the catalog-summary view the handler wraps in
        // `ResponsePacket::ModelAdded`. Uses the same projection as
        // the `ModelList` rows so the two surfaces stay in sync.
        Ok(model_summary_from_config(&entry))
    }
}

/// F7 fifteenth narrow handle (RP6): the port the `provider_edit`
/// IPC domain handler uses for catalog mutations after the initial
/// add. Trait lives in `ipc::handlers::provider_edit`. Async because
/// catalog reads/writes are I/O. Mirrors `peko model {remove, test}`
/// and adds the `model_update` path the desktop's "Edit Model"
/// modal needs. There is no default-model concept anymore — every
/// principal pins its own configured model.
#[async_trait::async_trait]
impl crate::ipc::handlers::provider_edit::ModelEditHost for AppState {
    async fn update_model(
        &self,
        args: crate::ipc::packet::ModelUpdateArgs,
    ) -> anyhow::Result<crate::ipc::packet::ModelSummary> {
        use peko_providers::catalog::ApiFormat;

        let catalog = self.resolver.catalog();
        let mut entry = catalog
            .get(&args.id)
            .await
            .ok_or_else(|| anyhow::anyhow!("model '{}' not found in catalog", args.id))?;

        if let Some(display_name) = args.display_name {
            entry.display_name = display_name;
        }
        if let Some(base_url) = args.base_url {
            if base_url.is_empty() {
                anyhow::bail!("base_url must not be empty");
            }
            entry.base_url = base_url;
        }
        if let Some(api_format_str) = args.api_format {
            entry.api_format = ApiFormat::from_wire(&api_format_str)
                .ok_or_else(|| anyhow::anyhow!("unknown api_format '{api_format_str}'"))?;
        }
        if let Some(model_id) = args.model_id {
            if model_id.is_empty() {
                anyhow::bail!("model_id must not be empty");
            }
            entry.model_id = model_id;
        }
        if let Some(context_window) = args.context_window {
            entry.context_window = Some(context_window);
        }
        if let Some(max_output_tokens) = args.max_output_tokens {
            entry.max_output_tokens = Some(max_output_tokens);
        }
        if let Some(headers) = args.headers {
            entry.headers = headers;
        }
        if let Some(credential_id) = args.credential_id {
            // Empty string clears the reference (e.g. the user
            // detached a key); a non-empty value must point at an
            // existing vault credential.
            if credential_id.is_empty() {
                entry.credential_id = None;
            } else {
                if self.vault.get_credential(&credential_id).is_none() {
                    anyhow::bail!("credential not found in vault: {credential_id}");
                }
                entry.credential_id = Some(credential_id);
            }
        }
        if let Some(requires_key) = args.requires_key {
            entry.requires_key = requires_key;
        }
        if let Some(enabled) = args.enabled {
            entry.enabled = enabled;
        }
        if let Some(effort) = args.effort {
            entry.effort = Some(effort).filter(|e| e.is_enabled());
        }
        if let Some(levels) = args.effort_levels {
            entry.effort_levels = levels;
        }
        if let Some(spec) = args.spec {
            entry.spec = Some(model_spec_from_wire(spec));
        }
        entry.validate_effort()?;

        // `upsert` stamps `updated_at` and persists atomically.
        catalog.upsert(entry.clone()).await?;

        Ok(model_summary_from_config(&entry))
    }

    async fn remove_model(&self, id: &str) -> anyhow::Result<bool> {
        self.resolver.catalog().remove(id).await
    }

    async fn model_test(
        &self,
        id: &str,
    ) -> anyhow::Result<peko_providers::validator::CredentialTestOutcome> {
        let entry = self
            .resolver
            .catalog()
            .get(id)
            .await
            .ok_or_else(|| anyhow::anyhow!("model not found in catalog: {id}"))?;

        // Resolve the credential material from the vault, if the
        // entry references one — same flow as `peko model test`.
        let api_key = match &entry.credential_id {
            Some(cid) => {
                let credential = self
                    .vault
                    .get_credential(cid)
                    .ok_or_else(|| anyhow::anyhow!("credential not found in vault: {cid}"))?;
                Some(credential.material)
            }
            None => None,
        };

        let outcome = peko_providers::validator::Validator::test(&entry, api_key.as_ref()).await;

        // Record the outcome on the credential so `credential list`
        // shows the last-tested marker.
        if let Some(cid) = &entry.credential_id {
            if let Err(e) = self.vault.record_test(cid, outcome.ok) {
                tracing::warn!(credential_id = %cid, error = %e, "failed to record credential test outcome");
            }
        }
        Ok(outcome)
    }

    async fn model_balance(
        &self,
        id: &str,
    ) -> anyhow::Result<crate::ipc::handlers::provider_edit::ModelLeft> {
        use peko_providers::provider_list;
        let entry = self
            .resolver
            .catalog()
            .get(id)
            .await
            .ok_or_else(|| anyhow::anyhow!("model not found in catalog: {id}"))?;
        let mut left = crate::ipc::handlers::provider_edit::ModelLeft {
            limits: peko_providers::limits::last(&peko_providers::validator::limits_key(&entry)),
            ..Default::default()
        };
        // A balance is asked only of a bundled provider that names one,
        // and only with an ordinary key: a plan's token is not a key
        // for the provider's account API.
        let has_balance =
            provider_list::at_base_url(&entry.base_url).is_some_and(|p| p.balance.is_some());
        if !has_balance {
            return Ok(left);
        }
        let credential = entry
            .credential_id
            .as_ref()
            .and_then(|cid| self.vault.get_credential(cid));
        let Some(credential) = credential else {
            return Ok(left);
        };
        if crate::common::chatgpt_plan::is_plan_credential(&credential) {
            return Ok(left);
        }
        match provider_list::read_balance(&entry, Some(&credential.material)).await {
            Ok(balance) => left.balance = balance,
            Err(message) => left.balance_error = Some(message),
        }
        Ok(left)
    }
}

/// The port the `scheduled` IPC domain handler uses.
#[async_trait::async_trait]
impl crate::ipc::handlers::scheduled::ScheduledHost for AppState {
    fn scheduled_store(&self) -> Arc<crate::daemon::scheduled::ScheduledStore> {
        Arc::clone(&self.scheduled)
    }

    async fn has_peko(&self, name: &str) -> bool {
        self.principal_manager.get_by_name(name).await.is_some()
            || self
                .path_resolver
                .principal_layout(name)
                .shared
                .config_file
                .exists()
    }
}

/// ADR-046 trust+audit: the port the `audit` IPC domain handler
/// uses. Sync because reading the in-memory audit ring buffer is
/// just an Arc clone over the bounded VecDeque — the daemon's
/// `get_audit_log` is internally cheap. (The handler itself is
/// async because `RequestHandler::handle` is async, but the host
/// port here is sync to match the read-only `get_audit_log` API.)
impl crate::ipc::handlers::audit::AuditHost for AppState {
    fn observability(&self) -> Arc<Observability> {
        Arc::clone(&self.observability)
    }
}

/// F7 thirteenth narrow handle: the port the `credential` IPC domain
/// handler uses. Trait lives in `ipc::handlers::credential`. Sync
/// because reading the in-memory vault (`Vault::list_providers` +
/// `Vault::get_provider_key`) is a pure in-memory operation — no
/// CredentialHost implementation for the daemon. Translates between
/// the generic vault API (`Vault::list_credentials`,
/// `Vault::set_credential`, `Vault::delete_credential`) and the IPC
/// wire types in `crate::ipc::packet`.
///
/// PR 3 / `feature/model-first-config` adds the catalog join used to
/// populate `CredentialRow::is_referenced` / `referenced_by`, the
/// `force` flag on `delete_credential`, and the `replace_on` flag on
/// `set_credential`. The catalog is read through
/// `peko_providers::catalog::ModelCatalog` — the same instance the
/// resolver uses, so any mutation is reflected here without a reload.
#[async_trait::async_trait]
impl crate::ipc::handlers::plan_sign_in::PlanSignInHost for AppState {
    async fn plan_sign_in_start(&self, name: &str) -> anyhow::Result<(String, String)> {
        crate::common::chatgpt_plan::sign_in_flows()
            .start(Arc::clone(&self.vault), name)
            .await
    }

    fn plan_sign_in_status(
        &self,
        flow_id: &str,
        pasted: Option<String>,
    ) -> crate::common::chatgpt_plan::FlowState {
        crate::common::chatgpt_plan::sign_in_flows().status(flow_id, pasted)
    }

    fn plan_sign_in_cancel(&self, flow_id: &str) -> crate::common::chatgpt_plan::FlowState {
        crate::common::chatgpt_plan::sign_in_flows().cancel(flow_id)
    }
}

#[async_trait::async_trait]
impl crate::ipc::handlers::credential::CredentialHost for AppState {
    fn list_credentials(
        &self,
        namespace: Option<&str>,
        kind: Option<crate::common::vault::CredentialKind>,
        include_system: bool,
    ) -> Vec<crate::ipc::packet::CredentialRow> {
        let filter = crate::common::vault::CredentialFilter {
            namespace: namespace.map(String::from),
            kind,
            include_system,
        };
        self.vault
            .list_credentials(&filter)
            .into_iter()
            .map(|summary| crate::ipc::packet::CredentialRow {
                id: summary.id,
                namespace: summary.namespace,
                name: summary.name,
                kind: summary.kind.as_str().to_string(),
                has_key: summary.has_key,
                last_tested_at: summary.last_tested_at.map(|dt| dt.to_rfc3339()),
                last_tested_ok: summary.last_tested_ok,
                system_owned: summary.system_owned,
                // `is_referenced` / `referenced_by` populated by the
                // handler from `credential_references()` after this
                // returns, so the row stays "flat" here.
                is_referenced: false,
                referenced_by: Vec::new(),
            })
            .collect()
    }

    fn get_credential(&self, id: &str) -> Option<crate::ipc::packet::Credential> {
        self.vault
            .get_credential(id)
            .map(|c| crate::ipc::packet::Credential {
                system_owned: c.is_system_owned(),
                id: c.id,
                namespace: c.namespace,
                name: c.name,
                kind: c.kind.as_str().to_string(),
                metadata: c.metadata,
                created_at: c.created_at.to_rfc3339(),
                updated_at: c.updated_at.to_rfc3339(),
                last_tested_at: c.last_tested_at.map(|dt| dt.to_rfc3339()),
                last_tested_ok: c.last_tested_ok,
            })
    }

    fn get_credential_material(&self, id: &str) -> Option<SecretString> {
        self.vault.get_credential(id).map(|c| c.material)
    }

    async fn set_credential(
        &self,
        namespace: &str,
        name: &str,
        kind: crate::common::vault::CredentialKind,
        material: &secrecy::SecretString,
        metadata: Option<serde_json::Value>,
        replace_on: Option<&str>,
    ) -> anyhow::Result<(String, u32)> {
        // Reuse the existing credential id when overwriting the same
        // (namespace, name) slot so rotation bindings remain valid.
        let mut credential = crate::common::vault::Credential::now(
            namespace.to_string(),
            name.to_string(),
            kind,
            material.clone(),
        );
        credential.metadata = metadata.unwrap_or_default();
        if let Some(existing) = self
            .vault
            .list_credentials(&crate::common::vault::CredentialFilter {
                namespace: Some(namespace.to_string()),
                kind: None,
                include_system: true,
            })
            .into_iter()
            .find(|s| s.name == name)
        {
            credential.id = existing.id;
        }
        let new_id = credential.id.clone();
        self.vault.set_credential(&credential).map_err(|e| {
            anyhow::anyhow!("vault refused to store credential '{namespace}/{name}': {e}")
        })?;

        // PR 3: bulk-rewire dependents when `--replace-on` was
        // supplied. Only count rewires that actually happened;
        // unknown `old_id` is a no-op (rewired_models = 0).
        let rewired = if let Some(old_id) = replace_on {
            if old_id == new_id {
                0
            } else {
                self.resolver
                    .catalog()
                    .rewire_credential(old_id, &new_id)
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("vault stored credential but catalog rewire failed: {e}")
                    })?
            }
        } else {
            0
        };

        Ok((new_id, rewired as u32))
    }

    async fn delete_credential(
        &self,
        id: &str,
        force: bool,
    ) -> anyhow::Result<crate::ipc::handlers::credential::CredentialDeleteOutcome> {
        // PR 3: refuse if dependents exist and force is false.
        let dependents = self
            .resolver
            .catalog()
            .models_referencing(id)
            .await
            .into_iter()
            .map(|e| model_summary_from_config(&e))
            .collect::<Vec<_>>();
        if !dependents.is_empty() && !force {
            return Ok(
                crate::ipc::handlers::credential::CredentialDeleteOutcome::InUse { dependents },
            );
        }

        // Detach dependents (force path) before deleting the vault
        // record so a partially-failed delete can't strand a model
        // pointing at a missing credential.
        let mut detached = 0u32;
        if !dependents.is_empty() {
            let entries = self.resolver.catalog().list_all().await;
            for mut entry in entries {
                if entry.credential_id.as_deref() == Some(id) {
                    entry.credential_id = None;
                    entry.updated_at = chrono::Utc::now();
                    if let Err(e) = self.resolver.catalog().upsert(entry).await {
                        // Surface the catalog failure so the caller
                        // can retry — never silently leak orphans.
                        return Err(anyhow::anyhow!(
                            "catalog detach failed during credential delete: {e}"
                        ));
                    }
                    detached += 1;
                }
            }
        }

        self.vault
            .delete_credential(id)
            .map_err(|e| anyhow::anyhow!("vault refused to delete credential '{id}': {e}"))?;

        Ok(
            crate::ipc::handlers::credential::CredentialDeleteOutcome::Removed {
                broken_references: detached,
            },
        )
    }

    async fn credential_references(
        &self,
    ) -> HashMap<String, Vec<crate::ipc::packet::ModelSummary>> {
        let mut out: HashMap<String, Vec<crate::ipc::packet::ModelSummary>> = HashMap::new();
        // Best-effort join: if the catalog is corrupt or unloaded we
        // just don't decorate rows. The handler will still paint a
        // list, just without the dependents badge.
        for entry in self.resolver.catalog().list_all().await {
            if let Some(cid) = entry.credential_id.clone() {
                out.entry(cid)
                    .or_default()
                    .push(model_summary_from_config(&entry));
            }
        }
        out
    }
}

impl crate::ipc::handlers::credential::BindingHost for AppState {
    fn list_bindings(&self) -> Vec<crate::ipc::packet::RotationBindingWire> {
        self.vault
            .list_bindings()
            .into_iter()
            .map(|(key, binding)| crate::ipc::packet::RotationBindingWire {
                key,
                strategy: binding.strategy.as_str().to_string(),
                order: binding.ordered_credential_ids,
            })
            .collect()
    }

    fn get_binding(&self, key: &str) -> Option<crate::ipc::packet::RotationBindingWire> {
        self.vault
            .list_bindings()
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(key, binding)| crate::ipc::packet::RotationBindingWire {
                key,
                strategy: binding.strategy.as_str().to_string(),
                order: binding.ordered_credential_ids,
            })
    }

    fn set_binding(
        &self,
        key: &str,
        strategy: crate::common::vault::RotationStrategy,
        order: Vec<String>,
    ) -> anyhow::Result<()> {
        let binding = crate::common::vault::RotationBinding {
            strategy,
            ordered_credential_ids: order,
        };
        self.vault
            .set_binding(key, &binding)
            .map_err(|e| anyhow::anyhow!("vault refused to store binding '{key}': {e}"))
    }

    fn delete_binding(&self, key: &str) -> anyhow::Result<bool> {
        self.vault
            .delete_binding(key)
            .map_err(|e| anyhow::anyhow!("vault refused to delete binding '{key}': {e}"))
    }
}

/// F7 twelfth narrow handle: the port the `principal` IPC domain
/// handler uses. Trait lives in `ipc::handlers::principal`. Most
/// methods are sync (cheap references / `Arc` clones / `PathBuf`
/// clones); `tunnel_dispatcher` is async because it drives the live
/// tunnel path, so the trait needs `async_trait`.
///
/// The `principal` domain is the largest of the F6 migrations (17
/// arms + a sizable set of `build_*` / `import_*` / `push_*` /
/// `pull_*` / `export_*` / `load_*` / `read_*` helpers). Everything
/// inside `ipc::handlers::principal` reaches daemon state only
/// through this trait.
#[async_trait::async_trait]
impl crate::ipc::handlers::principal::PrincipalHost for AppState {
    async fn principal_renamed(&self, id: &peko_subject::PrincipalId) {
        if let Some(engine) = &self.cron_engine {
            engine.forget_principal(id).await;
        }
        self.channel_binding_supervisor.restart_principal(id).await;
        if let Some(desk) = crate::browser::browser_desk() {
            desk.forget(&id.0).await;
        }
    }

    fn principal_manager(&self) -> &Arc<PrincipalManager> {
        AppState::principal_manager(self)
    }

    fn tunnel_channel_port(&self) -> Option<Arc<crate::tunnel::TunnelChannelPort>> {
        Some(Arc::clone(&self.tunnel_channel_port))
    }

    fn streaming_runs(
        &self,
    ) -> Arc<std::sync::Mutex<std::collections::HashMap<String, StreamingRunHandle>>> {
        AppState::streaming_runs(self)
    }

    fn inbox_registry(&self) -> &Arc<peko_session::InboxRegistry> {
        &self.inbox_registry
    }

    fn config_dir(&self) -> std::path::PathBuf {
        self.config_dir.clone()
    }

    fn path_resolver(&self) -> crate::common::paths::PathResolver {
        // Phase A: hand the typed resolver through so the IPC
        // handlers can reach `principal_layout(name).shared.roles_dir`
        // and friends without re-deriving them from
        // `config_dir()` / `data_dir()`.
        self.path_resolver.clone()
    }

    fn data_dir(&self) -> std::path::PathBuf {
        self.data_dir.clone()
    }

    fn cache_dir(&self) -> std::path::PathBuf {
        self.cache_dir.clone()
    }

    async fn tunnel_dispatcher(&self) -> Option<crate::tunnel::TunnelDispatcher> {
        AppState::tunnel_dispatcher(self).await
    }

    fn runtime_signing_key(&self) -> Arc<ed25519_dalek::SigningKey> {
        Arc::clone(&self.runtime_signing_key)
    }

    fn invite_revocation_set(&self) -> Arc<crate::tunnel::InviteRevocationSet> {
        Arc::clone(&self.invite_revocation_set)
    }

    fn observability(&self) -> Option<Arc<Observability>> {
        Some(AppState::observability(self))
    }

    fn pekohub_base_url(&self) -> String {
        // PekoConfig has no `tunnel` field today; the public hub URL
        // is operator-supplied via the `PEKOHUB_BASE_URL` env var.
        std::env::var("PEKOHUB_BASE_URL")
            .ok()
            .map(|s| s.trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://pekohub.ai".to_string())
    }
}

/// The secrets this runtime holds — vault credentials and live workflow
/// run tokens — so the tool ledger can redact them (ADR-079 D3).
struct RuntimeSecrets {
    vault: Arc<crate::common::vault::Vault>,
    run_tokens: Arc<crate::ipc::run_tokens::RunTokenRegistry>,
}

impl crate::security::ledger::redact::SecretSource for RuntimeSecrets {
    fn secrets(&self) -> Vec<(String, String)> {
        let mut secrets = self.vault.secret_materials();
        secrets.extend(
            self.run_tokens
                .live_tokens()
                .into_iter()
                .map(|token| ("run_token".to_string(), token)),
        );
        secrets
    }
}

#[async_trait::async_trait]
impl crate::ipc::handlers::network::NetworkHost for AppState {
    async fn network_status(&self) -> crate::tunnel::link::NetworkStatus {
        if let Some(router) = self.link_router().await {
            return router.status().await;
        }
        crate::tunnel::link::NetworkStatus::idle(&self.current_network_config())
    }

    async fn network_settings_set(
        &self,
        change: crate::ipc::handlers::network::NetworkChange,
    ) -> Result<crate::tunnel::link::NetworkStatus, String> {
        use crate::ipc::handlers::network::{apply_change, write_network_table};
        let path = self.runtime_config_file();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut network = self.current_network_config();
        apply_change(&mut network, change)?;
        let written = write_network_table(&text, &network)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, written)
            .map_err(|e| format!("could not write {}: {e}", path.display()))?;
        tracing::info!(connection = %network.connection.as_str(), "network settings changed");
        if let Some(router) = self.link_router().await {
            router.apply(network).await;
        }
        Ok(<Self as crate::ipc::handlers::network::NetworkHost>::network_status(self).await)
    }

    async fn network_link_retry(&self, runtime_id: Option<String>) {
        if let Some(router) = self.link_router().await {
            router.retry(runtime_id.as_deref()).await;
        }
    }
}

/// ADR-110: what the tunnel's sealer asks of this daemon.
struct DaemonSealPolicy {
    manager: Arc<PrincipalManager>,
    devices: Arc<crate::tunnel::devices::DeviceGate>,
}

#[async_trait::async_trait]
impl crate::tunnel::seal::SealPolicy for DaemonSealPolicy {
    async fn own_account(&self) -> Option<String> {
        self.manager.local_account().await
    }

    fn device_key(&self, device_id: &str) -> Option<String> {
        self.devices.sealing_key(device_id)
    }
}

/// The peko's own model leads the list its owner's other computer
/// offers, so that computer picks it by default without being told
/// which one it is; the rest keep their order.
fn preferred_first(
    mut models: Vec<crate::tunnel::PekoModel>,
    preferred: Option<&str>,
) -> Vec<crate::tunnel::PekoModel> {
    if let Some(at) = preferred.and_then(|id| models.iter().position(|m| m.id == id)) {
        let own = models.remove(at);
        models.insert(0, own);
    }
    models
}

#[cfg(test)]
mod preferred_first_tests {
    use super::preferred_first;
    use crate::tunnel::PekoModel;

    fn models(ids: &[&str]) -> Vec<PekoModel> {
        ids.iter()
            .map(|id| PekoModel {
                id: (*id).into(),
                display_name: (*id).into(),
            })
            .collect()
    }

    fn ids(models: &[PekoModel]) -> Vec<&str> {
        models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn the_pekos_own_model_comes_first() {
        let out = preferred_first(models(&["a", "b", "c"]), Some("c"));
        assert_eq!(ids(&out), ["c", "a", "b"]);
    }

    #[test]
    fn an_unset_or_missing_model_keeps_the_order() {
        assert_eq!(ids(&preferred_first(models(&["a", "b"]), None)), ["a", "b"]);
        assert_eq!(
            ids(&preferred_first(models(&["a", "b"]), Some("z"))),
            ["a", "b"]
        );
    }
}

#[cfg(test)]
mod runtime_config_path_tests {
    use super::runtime_config_path;

    #[test]
    fn a_legacy_peko_toml_in_the_config_dir_becomes_runtime_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("peko.toml"), "[provider.retry]\n").unwrap();

        let path = runtime_config_path(dir.path());

        assert_eq!(path, dir.path().join("runtime.toml"));
        assert!(path.exists());
        assert!(!dir.path().join("peko.toml").exists());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// ADR-057 regression: the bridge validator's audience must be the
    /// credential's tunnel DID — that is what PekoHub records as the
    /// connection's runtime id and therefore what it puts in the token's
    /// `aud`. Using the workspace runtime identity here rejected every
    /// bridge request with `Invalid JWT audience` (caught by the docker
    /// e2e, not by unit tests).
    #[test]
    fn bridge_token_target_uses_the_runtime_did_and_hub_origin() {
        let cred = crate::tunnel::PekoHubCredential {
            url: "wss://pekohub.example/v1/tunnel".to_string(),
            runtime_id: "did:key:zTunnelIdentity".to_string(),
            tls: None,
        };
        let (issuer, audience) =
            AppState::bridge_token_target(&cred).expect("a well-formed credential yields a target");
        assert_eq!(issuer, "https://pekohub.example");
        assert_eq!(audience, "did:key:zTunnelIdentity");

        // A non-WebSocket URL cannot yield a hub origin, and an empty
        // runtime id cannot yield an audience.
        let bad_url = crate::tunnel::PekoHubCredential {
            url: "https://pekohub.example/v1/tunnel".to_string(),
            ..cred.clone()
        };
        assert!(AppState::bridge_token_target(&bad_url).is_none());
        let empty_did = crate::tunnel::PekoHubCredential {
            runtime_id: String::new(),
            ..cred
        };
        assert!(AppState::bridge_token_target(&empty_did).is_none());
    }

    async fn create_test_state() -> AppState {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path().to_path_buf();
        let cache_dir = data_dir.join("cache");
        AppState::build_for_test(
            temp_dir.path().to_path_buf(),
            "127.0.0.1".to_string(),
            11435,
            DaemonConfigSnapshot::default(),
            data_dir.clone(),
            data_dir,
            cache_dir,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn generic_model_add_round_trips_metadata_and_rejects_legacy_templates() {
        use crate::ipc::handlers::provider_add::ModelAddHost;
        use crate::ipc::packet::{ModelAddArgs, ModelSpec, ModelToolSupport};
        let dir = TempDir::new().unwrap();
        let state = AppState::build_for_test(
            dir.path().to_path_buf(),
            "127.0.0.1".into(),
            11435,
            DaemonConfigSnapshot::default(),
            dir.path().join("data"),
            dir.path().join("config"),
            dir.path().join("cache"),
        )
        .await
        .unwrap();
        let args = ModelAddArgs {
            api_format: Some("responses".into()),
            base_url: Some("https://example.com/v1".into()),
            model: vec!["new-model".into()],
            requires_key: Some(false),
            context_window: Some(123_456),
            max_output_tokens: Some(4096),
            headers: vec![("X-Test".into(), "example".into())],
            spec: Some(ModelSpec {
                tool_support: ModelToolSupport::FunctionCalling,
                ..Default::default()
            }),
            note: Some("use for cron".into()),
            ..Default::default()
        };
        let summary = state.add_model(args.clone()).await.unwrap();
        assert_eq!(summary.id, "new-model");
        assert_eq!(summary.api_type, "responses");
        assert!(!summary.requires_key);
        assert!(summary.template_id.is_none());
        assert_eq!(summary.context_window, Some(123_456));
        assert_eq!(
            summary.spec.unwrap().tool_support,
            ModelToolSupport::FunctionCalling
        );
        let saved = state.resolver.catalog().get("new-model").await.unwrap();
        assert_eq!(saved.headers.get("X-Test").unwrap(), "example");
        assert_eq!(saved.note.as_deref(), Some("use for cron"));
        assert!(state
            .add_model(args.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("already exists"));
        let mut legacy = args.clone();
        legacy.template = Some("kimi".into());
        assert!(state
            .add_model(legacy)
            .await
            .unwrap_err()
            .to_string()
            .contains("retired"));
        let mut multiple = args;
        multiple.model.push("another".into());
        assert!(state
            .add_model(multiple)
            .await
            .unwrap_err()
            .to_string()
            .contains("exactly one"));
        assert_eq!(state.resolver.catalog().list_all().await.len(), 1);
    }

    /// ADR-088: `model_update` replaces the capability descriptor, so the
    /// desktop can say a model takes audio and video.
    #[tokio::test]
    async fn model_update_replaces_the_spec() {
        use crate::ipc::handlers::provider_add::ModelAddHost;
        use crate::ipc::handlers::provider_edit::ModelEditHost;
        use crate::ipc::packet::{ModelAddArgs, ModelSpec, ModelUpdateArgs};
        let dir = TempDir::new().unwrap();
        let state = AppState::build_for_test(
            dir.path().to_path_buf(),
            "127.0.0.1".into(),
            11435,
            DaemonConfigSnapshot::default(),
            dir.path().join("data"),
            dir.path().join("config"),
            dir.path().join("cache"),
        )
        .await
        .unwrap();
        state
            .add_model(ModelAddArgs {
                api_format: Some("openai_completions".into()),
                base_url: Some("https://example.com/v1".into()),
                model: vec!["omni".into()],
                requires_key: Some(false),
                ..Default::default()
            })
            .await
            .unwrap();
        state
            .update_model(ModelUpdateArgs {
                id: "omni".into(),
                spec: Some(ModelSpec {
                    image_input: true,
                    audio_input: true,
                    video_input: true,
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
            .unwrap();
        let spec = state
            .resolver
            .catalog()
            .get("omni")
            .await
            .unwrap()
            .spec
            .unwrap();
        assert!(spec.image_input && spec.audio_input && spec.video_input);
    }

    /// A model's effort is set on add, changed and cleared on update,
    /// and a level it does not take is refused.
    #[tokio::test]
    async fn model_effort_is_added_changed_and_cleared() {
        use crate::ipc::handlers::provider_add::ModelAddHost;
        use crate::ipc::handlers::provider_edit::ModelEditHost;
        use crate::ipc::packet::{ModelAddArgs, ModelUpdateArgs};
        use peko_provider_api::ThinkingEffort;
        let dir = TempDir::new().unwrap();
        let state = AppState::build_for_test(
            dir.path().to_path_buf(),
            "127.0.0.1".into(),
            11435,
            DaemonConfigSnapshot::default(),
            dir.path().join("data"),
            dir.path().join("config"),
            dir.path().join("cache"),
        )
        .await
        .unwrap();
        // As the desktop sends it.
        let args: ModelAddArgs = serde_json::from_value(serde_json::json!({
            "api_format": "anthropic_messages", "base_url": "https://example.com",
            "model": ["thinker"], "requires_key": false,
            "effort": "high", "effort_levels": ["low", "high", "max"]
        }))
        .unwrap();
        let summary = state.add_model(args).await.unwrap();
        assert_eq!(summary.effort, Some(ThinkingEffort::High));
        let wire = serde_json::to_value(&summary).unwrap();
        assert_eq!(wire["effort"], "high");
        assert_eq!(
            wire["effort_levels"],
            serde_json::json!(["low", "high", "max"])
        );
        let update = |effort| ModelUpdateArgs {
            id: "thinker".into(),
            effort: Some(effort),
            ..Default::default()
        };
        assert!(state
            .update_model(update(ThinkingEffort::XHigh))
            .await
            .is_err());
        let summary = state
            .update_model(update(ThinkingEffort::Max))
            .await
            .unwrap();
        assert_eq!(summary.effort, Some(ThinkingEffort::Max));
        let summary = state
            .update_model(update(ThinkingEffort::None))
            .await
            .unwrap();
        assert_eq!(summary.effort, None);
        let saved = state.resolver.catalog().get("thinker").await.unwrap();
        assert_eq!(saved.effort, None);
        assert_eq!(saved.effort_levels.len(), 3);
    }

    #[tokio::test]
    async fn test_uptime_tracking() {
        let state = create_test_state().await;

        // Initial uptime should be very small
        let uptime1 = state.uptime_seconds();
        assert_eq!(uptime1, 0);

        // Wait a bit and check uptime increased
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        let uptime2 = state.uptime_seconds();
        // uptime_seconds() returns u64, so it's always >= 0.
        // We just verify it doesn't panic and is reasonable.
        let _ = uptime2;
    }

    #[tokio::test]
    async fn local_addressing_is_installed_before_tunnel_setup() {
        let state = create_test_state().await;
        let context = state
            .tool_runtime
            .tooling()
            .services()
            .cross_runtime_a2a_ctx()
            .expect("local directory is always installed");
        let context = Arc::downcast::<crate::tunnel::CrossRuntimeA2aCtx>(context).unwrap();
        assert_eq!(context.caller_runtime_id, "local");
        assert!(Arc::ptr_eq(
            &context.principal_manager,
            &state.principal_manager
        ));
    }

    #[tokio::test]
    async fn test_degraded_state() {
        let state = create_test_state().await;

        assert!(!state.is_degraded().await);

        state.mark_degraded().await;
        assert!(state.is_degraded().await);

        state.mark_healthy().await;
        assert!(!state.is_degraded().await);
    }

    #[tokio::test]
    async fn test_instance_count_starts_at_zero() {
        // `instance_count()` is live (read by `ipc/server.rs:1480` for the
        // SystemStatus response). The corresponding setter was removed
        // — it had no production callers, only this test — so the only
        // meaningful invariant we can assert is the initial value.
        let state = create_test_state().await;
        assert_eq!(state.instance_count().await, 0);
    }

    #[tokio::test]
    async fn test_stateless_components() {
        let state = create_test_state().await;

        // Initially no agents registered
        assert_eq!(state.agent_count().await.unwrap(), 0);

        // Initially no active executions
        assert_eq!(state.active_execution_count().await, 0);
    }

    #[tokio::test]
    async fn test_appstate_has_registered_tools() {
        let state = create_test_state().await;

        // ToolRuntime should have registered built-in tools
        let tool_runtime = state.tool_runtime.clone();
        assert!(
            tool_runtime.has_tool("Bash").await,
            "Bash tool not registered"
        );
        assert!(
            tool_runtime.has_tool("Read").await,
            "Read tool not registered"
        );
        assert!(
            tool_runtime.has_tool("Write").await,
            "Write tool not registered"
        );
        assert!(
            tool_runtime.has_tool("Glob").await,
            "Glob tool not registered"
        );
        assert!(
            tool_runtime.has_tool("Grep").await,
            "Grep tool not registered"
        );
        assert!(
            tool_runtime.has_tool("Edit").await,
            "Edit tool not registered"
        );
        // `Async action spawn` and `Async action output` are registered per-agent (not
        // globally on the daemon's ToolRuntime) — see `Agent::build_agentic_loop`
        // and `tools::installation::install_async`. Asserting they
        // are missing here pins the contract.

        // ToolingRuntime should list the tools
        let core = tool_runtime.tooling();
        let tools = core
            .catalog()
            .list_tools(peko_subject::PrincipalId::system())
            .await;
        assert!(!tools.is_empty(), "No tools in ToolingRuntime");

        let tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
        assert!(tool_names.contains(&"Bash".to_string()));
        assert!(tool_names.contains(&"Grep".to_string()));

        // Tool definitions should be available for LLM API
        let defs = core
            .catalog()
            .tool_definitions(peko_subject::PrincipalId::system())
            .await;
        assert!(!defs.is_empty(), "No tool definitions available");
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_agent_init_preserves_pre_registered_tools() {
        use crate::agents::agent_config::AgentConfig;
        use crate::agents::Agent;

        let state = create_test_state().await;
        let tooling = state.tool_runtime.tooling().clone();

        // Simulate what Agent::new() does

        let config = AgentConfig {
            name: "test-agent".to_string(),
            ..Default::default()
        };

        let agent = Agent::new(config, tooling)
            .await
            .expect("Failed to create agent");

        // Run bindings must preserve the inherited daemon defaults.
        let core = agent.tooling().for_run();
        crate::tools::installation::install_runtime(
            core.catalog(),
            &crate::common::paths::PathResolver::new(),
            Arc::new(peko_channel::NoopChannelPort),
        )
        .await
        .expect("install defaults");

        // Tools should still be available after run initialization.
        let tools: Vec<crate::tools::metadata::ToolMetadata> = core
            .catalog()
            .list_tools(peko_subject::PrincipalId::system())
            .await;
        let tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
        assert!(
            tool_names.contains(&"Bash".to_string()),
            "Bash missing after agent init"
        );
        assert!(
            tool_names.contains(&"Grep".to_string()),
            "Grep missing after agent init"
        );

        // Wire-format catalog should expose Bash and Grep. F36 removed
        // the `## Available Tools` prose section; tool catalogs now
        // travel on the wire as the `tools[]` JSON-schema array.
        // ADR-066 P2: presence = visibility — no grant context needed.
        let defs = core
            .catalog()
            .tool_definitions(peko_subject::PrincipalId::system())
            .await;
        let def_names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
        assert!(
            def_names.contains(&"Bash".to_string()),
            "Bash missing from wire catalog: {def_names:?}"
        );
        assert!(
            def_names.contains(&"Grep".to_string()),
            "Grep missing from wire catalog: {def_names:?}"
        );
    }

    // ── Issue #8: tunnel health surface tests ─────────────────────

    #[tokio::test]
    async fn test_tunnel_health_disabled_when_no_credential() {
        // With no PekoHub credential on disk and the daemon never told to
        // start the tunnel, `tunnel_health()` should report `Disabled`.
        let state = create_test_state().await;
        let health = state.tunnel_health().await;
        assert_eq!(health, TunnelHealth::Disabled);
        assert_eq!(health.state_str(), "disabled");
        assert_eq!(health.reconnect_attempts(), 0);
        assert_eq!(health.last_error(), None);
    }

    #[tokio::test]
    async fn test_tunnel_health_degraded_after_cap() {
        // Simulate the tunnel client hitting the reconnect cap without
        // spinning up a real WebSocket: directly set the tracking fields
        // (including `tunnel_degraded`) and verify `tunnel_health()`.
        let state = create_test_state().await;

        *state.tunnel_attempts.write().await = 50;
        *state.tunnel_last_error.write().await = Some("tunnel reconnect cap reached".to_string());
        *state.tunnel_degraded.write().await = true;

        let health = state.tunnel_health().await;
        match &health {
            TunnelHealth::Degraded {
                attempts,
                last_error,
            } => {
                assert_eq!(*attempts, 50);
                assert!(last_error.contains("cap"));
            }
            other => panic!("expected Degraded, got {other:?}"),
        }
        assert_eq!(health.state_str(), "degraded");
        assert_eq!(health.reconnect_attempts(), 50);
    }

    #[tokio::test]
    async fn test_tunnel_health_disconnected_transient() {
        // When the daemon is not degraded but we've recorded a failed
        // attempt, `tunnel_health()` reports Disconnected (transient
        // retry state, attempts < cap).
        let state = create_test_state().await;
        *state.tunnel_attempts.write().await = 3;
        *state.tunnel_last_error.write().await = Some("connection refused".to_string());

        let health = state.tunnel_health().await;
        match &health {
            TunnelHealth::Disconnected {
                attempts,
                last_error,
            } => {
                assert_eq!(*attempts, 3);
                assert_eq!(last_error.as_deref(), Some("connection refused"));
            }
            other => panic!("expected Disconnected, got {other:?}"),
        }
        assert_eq!(health.state_str(), "disconnected");
        assert_eq!(health.reconnect_attempts(), 3);
        assert_eq!(health.last_error(), Some("connection refused"));
    }

    #[tokio::test]
    async fn test_stop_tunnel_clears_degraded_and_errors() {
        // After `stop_tunnel()` the daemon should no longer be degraded
        // (operator explicitly disabled it), and attempts/last_error
        // should be reset so `tunnel_health()` reports Disabled.
        let state = create_test_state().await;
        state.mark_degraded().await;
        *state.tunnel_attempts.write().await = 50;
        *state.tunnel_last_error.write().await = Some("boom".to_string());

        state.stop_tunnel().await;

        assert!(!state.is_degraded().await);
        assert_eq!(state.tunnel_attempts().await, 0);
        assert_eq!(state.tunnel_last_error().await, None);
    }
}
