//! `principal` domain request handler (F6 step 5).
//!
//! Owns the principal lifecycle IPC variants: `PrincipalList`,
//! `PrincipalGet`, `PrincipalSend`, `PrincipalSendStream`,
//! `PrincipalStop`, `PrincipalLog`, `PrincipalLogWatch`,
//! `PrincipalExport`,
//! `PrincipalImportPreview`, `PrincipalImport`, `PrincipalGrantPermission`,
//! `PrincipalRevokePermission`, `PrincipalPermissions`,
//! `PrincipalSetStatus`, `PrincipalRegister`. This is the largest
//! F6 domain — it owns the root-agent streaming machinery, the
//! `.peko` package import/export, and the principal-scoped
//! permission system (ADR-033).
//!
//! The handler holds a narrow [`PrincipalHost`] port; the daemon-side
//! implementation (`AppState`) is reached only through the trait, so
//! this module never imports `crate::daemon::state::AppState` directly.
//!
//! Boundary rules:
//! - Dependency inversion: the consumer (`ipc::handlers::principal`)
//!   defines the [`PrincipalHost`] trait; the producer (`daemon::state`)
//!   implements it (same pattern as the rest of the F6/F7 handler family).
//! - F6: this module must not import any other `ipc::handlers::*` module.
//!
//! The trait deliberately exposes only the accessors the principal
//! arms and helpers actually need (principal manager, streaming
//! cancel-token registry, inbox registry, extension store, trust
//! store, config/data/cache dir paths, and the tunnel dispatcher).

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use crate::agents::subagent_executor::StreamingResumeOutcome;
use crate::common::paths::PathResolver;
use crate::daemon::session_leftovers::{take_written, STOP_NOTE};
use crate::daemon::state::StreamingRunHandle;
use crate::ipc::handlers::RequestHandler;
use crate::ipc::packet::{
    ApprovalInfo, PrincipalLogMessage, RequestPacket, ResponsePacket, RunFailureInfo,
    RunUsageSummary, SecretRequestInfo, ToolErrorEntry, PRINCIPAL_LOG_SCHEMA_VERSION,
};
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::send_response::send_response;
use crate::ipc::server::PeerAddr;
use crate::principal::manager::{IngressError, IngressMode, IngressOutcome, PrincipalManager};
use crate::principal::peer_dm::{find_peer_dm_channel, post_peer_dm_inbound, post_peer_dm_reply};
use crate::principal::router::{ChannelContext, ChannelKind};
use crate::principal::Principal;
use crate::tunnel::TunnelDispatcher;
use async_trait::async_trait;
use chrono::Utc;
use peko_auth::caller::CallerContext;
use peko_auth::ownership::{
    check_permission, principal_resource, Permission, PermissionGrant, Resource,
};
use peko_auth::ActorRef;
use peko_channel::{ChannelId, ChannelPort};
use peko_engine::AgenticEvent;
use peko_protocol::channel::ChannelEvent;
use peko_protocol::ipc::HEARTBEAT_INTERVAL_SECS;
use std::time::Duration;
use tracing::warn;

use peko_session::SteeringMessage;

mod access;
mod avatar;
mod sent_watch;

// ─── Principal log / preview types (privately owned by this handler) ──

/// Preview summary for a `.peko` package, produced server-side
/// before the destructive import step.
#[derive(Debug)]
pub struct PrincipalImportPreview {
    name: String,
    version: String,
    did: String,
    description: Option<String>,
    agents: Vec<String>,
    inventory: crate::registry::packaging::ExecutableInventory,
    manifest_checksum: String,
    validation_errors: Vec<String>,
    validation_warnings: Vec<String>,
}

/// Errors surfaced by `PrincipalHandler::read_principal_log`. The match
/// arm maps each variant into a `ResponsePacket::Error` with a stable
/// error-code prefix so the CLI can render a useful message without
/// parsing the human-readable body.
#[derive(Debug)]
enum PrincipalLogError {
    NotFound(String),
    Forbidden(String),
    /// Cursor was malformed, bound to another thread, or issued by an
    /// older log schema. Distinct from `Internal` so the CLI can
    /// recover by dropping the cursor and retrying the read.
    BadCursor(String),
    Internal(String),
}

/// Successful read shape consumed by the `PrincipalLog` response.
/// Maps to `ResponsePacket::PrincipalLog`'s paged chat-message shape.
#[derive(Debug)]
struct PrincipalLogResponse {
    name: String,
    peer: ActorRef,
    messages: Vec<PrincipalLogMessage>,
    next_cursor: Option<String>,
    has_more: bool,
    run_failure: Option<crate::principal::run_failure::RunFailure>,
    /// The conversation's parked run, if any (ADR-089 D2).
    parked: Option<crate::principal::parking::ParkedRun>,
    /// The DM channel the thread is (ADR-126).
    channel: Option<ChannelId>,
}

/// RAII guard that removes a `PrincipalSendStream` run from the
/// `streaming_runs` registry on drop. The streaming handler holds one
/// of these for the lifetime of the run so registry cleanup happens on
/// every return path — natural completion, sink-write error, panic —
/// without needing a removal call at every `?`/`return` site.
struct StreamingRunGuard {
    registry: Arc<Mutex<HashMap<String, StreamingRunHandle>>>,
    session_id: String,
}

impl Drop for StreamingRunGuard {
    fn drop(&mut self) {
        if let Ok(mut runs) = self.registry.lock() {
            runs.remove(&self.session_id);
        }
    }
}

/// Selects between the two IPC variants of `PrincipalSend`.
///
/// Both variants go through the same root-router streaming path
/// (`run_principal_send`) and the same `streaming_runs` registry, so
/// the only difference at the wire level is the success-packet shape:
///
/// - `OneShot` emits `PrincipalSent { content }` then `Done`. Used by
///   the `RequestPacket::PrincipalSend` handler (peko-desktop's
///   `usePrincipalSend` with no `onChunk`).
/// - `Streaming` emits zero-or-more `PrincipalSentChunk { delta }`
///   packets followed by `PrincipalSentDone { content }` and `Done`.
///   Used by the `RequestPacket::PrincipalSendStream` handler.
///
/// Both variants are stoppable: the cancel token is registered
/// in `streaming_runs` regardless of which variant the caller chose,
/// so `peko stop` works uniformly.
#[derive(Copy, Clone)]
enum PrincipalSendResponseKind {
    OneShot,
    Streaming,
}

// ─── Host port ────────────────────────────────────────────────────────

/// Narrow port the `principal` handler uses to reach daemon state.
///
/// `AppState` is the sole implementor. Most methods are sync (cheap
/// references / `Arc` clones / `PathBuf` clones); `tunnel_dispatcher`
/// is async because it drives the live tunnel path, so the trait needs
/// `async_trait`.
#[async_trait]
pub(crate) trait PrincipalHost: Send + Sync {
    /// In-memory principal manager. Powers `PrincipalList` /
    /// `PrincipalGet` / `PrincipalSend*` / `PrincipalLog` /
    /// `PrincipalGrantPermission` / `PrincipalRevokePermission` /
    /// `PrincipalSetStatus` / `PrincipalRegister`. Phase 11:
    /// `PrincipalLog` reads the peer DM channel through the manager's
    /// `channel_port()` — the trait no longer carries a chat-log
    /// accessor.
    fn principal_manager(&self) -> &Arc<PrincipalManager>;

    /// ADR-142: the peko `id` was renamed and loaded again under its new
    /// name; the daemon's per-peko parts (schedulers, channel subscribers
    /// and turn drivers, browser) let go of its old folder. Test hosts
    /// have none.
    async fn principal_renamed(&self, _id: &peko_subject::PrincipalId) {}

    /// Soft-interrupt cancel-token registry for in-flight root-agent
    /// runs, keyed by peer child session id. The handler inserts on
    /// start, removes on drop (StreamingRunGuard), and
    /// `PrincipalStop` looks up the run by session id and flips the
    /// cancel token.
    fn streaming_runs(&self) -> Arc<Mutex<HashMap<String, StreamingRunHandle>>>;

    /// Principal-session inbox registry. Used by `PrincipalStop` to
    /// leave a stop-context note for the next run, and by the Gap-2
    /// steering drain at the end of a send run.
    fn inbox_registry(&self) -> &Arc<peko_session::InboxRegistry>;

    /// Daemon config dir, used by helpers that build a `PathResolver`
    /// for principal/identity paths.
    fn config_dir(&self) -> std::path::PathBuf;

    /// Typed path resolver. **Phase A:** preferred over
    /// `config_dir()` / `data_dir()` for any new code that needs to
    /// reach per-tier roots.
    fn path_resolver(&self) -> PathResolver;

    /// Daemon data dir.
    fn data_dir(&self) -> std::path::PathBuf;

    /// Daemon cache directory used by principal runtime paths.
    fn cache_dir(&self) -> std::path::PathBuf;

    /// Live outbound tunnel dispatcher (F5 / F7 fourth-narrow-handle
    /// surface). `None` when tunnel is not active. Powers
    /// `PrincipalSetStatus` / `PrincipalRegister` /
    /// `PrincipalGrant*` / `PrincipalRevoke*` propagation to the hub.
    async fn tunnel_dispatcher(&self) -> Option<TunnelDispatcher>;

    /// PR #11: ed25519 signing key used to mint invite tokens. The
    /// minted token encodes the principal's `claims` plus a
    /// signature produced with this key; the dispatcher's
    /// `check_request_allowed` verifies the signature with the
    /// matching `VerifyingKey` on inbound proxied requests.
    fn runtime_signing_key(&self) -> Arc<ed25519_dalek::SigningKey>;

    /// The revoked invite tokens, shared with the dispatcher, which reads
    /// them on every inbound proxied request.
    fn invite_revocation_set(&self) -> Arc<crate::tunnel::InviteRevocationSet>;

    /// PR #11: pekohub base URL (e.g. `https://hub.example.com`).
    /// The mint handler embeds the URL into the response so the
    /// CLI / desktop can hand the recipient a ready-to-paste share
    /// link. Falls back to the `PEKOHUB_BASE_URL` env var or
    /// `https://pekohub.org` if the runtime has no configured hub.
    fn pekohub_base_url(&self) -> String;

    /// ADR-137 D5: the port that asks other computers for a peko's
    /// picture. `None` (test hosts) leaves only this computer's pictures
    /// and PekoHub's copies.
    fn tunnel_channel_port(&self) -> Option<Arc<crate::tunnel::TunnelChannelPort>> {
        None
    }

    /// Observability hub for the ADR-066 D9 `Security` audit event a
    /// denied cross-principal write emits. Default `None` (test hosts)
    /// skips the event — the denial still fails closed.
    fn observability(&self) -> Option<Arc<peko_observability::Observability>> {
        None
    }

    /// Build a per-call authority that projects this
    /// handler's caller subject. Handlers MUST call this when they
    /// intend to write — the returned authority is the only one
    /// entitled to clear the Shared-write actor gate (peer-as-User
    /// on Shared, peer-as-Public on Local). The default impl
    /// constructs the authority from the caller's subject via
    /// `RuntimeAuthority::for_caller`; production hosts inherit this
    /// default because `for_caller` already accepts any verified
    /// `ActorRef`. ADR-066 D9: the authority also carries the host's
    /// audit sink so ownership denials emit a `Security` event.
    fn authority_for(&self, caller: &CallerContext) -> crate::common::authority::RuntimeAuthority {
        crate::common::authority::RuntimeAuthority::for_caller(
            self.path_resolver(),
            caller.subject().clone(),
        )
        .with_audit_sink(self.observability())
    }
}

// ─── Handler ──────────────────────────────────────────────────────────

/// This runtime's identity comparison (ADR-081 D1).
fn host_keys(host: &dyn PrincipalHost) -> Box<dyn peko_subject::ActorKeys> {
    crate::security::shared_actor_keys(host.principal_manager().channel_port())
}

/// `principal` domain request handler. Constructed with an
/// `Arc<dyn PrincipalHost>` (typically `Arc::new(app_state.clone())`
/// from the dispatcher).
pub(crate) struct PrincipalHandler {
    host: Arc<dyn PrincipalHost>,
}

impl PrincipalHandler {
    pub(crate) fn new(host: Arc<dyn PrincipalHost>) -> Self {
        Self { host }
    }
}

#[async_trait]
impl RequestHandler for PrincipalHandler {
    fn domain(&self) -> &'static str {
        "principal"
    }

    fn matches(&self, request: &RequestPacket) -> bool {
        matches!(
            request,
            RequestPacket::PrincipalList { .. }
                | RequestPacket::PrincipalGet { .. }
                | RequestPacket::PrincipalSend { .. }
                | RequestPacket::PrincipalSendStream { .. }
                | RequestPacket::PrincipalStop { .. }
                | RequestPacket::ApprovalList { .. }
                | RequestPacket::PrincipalSetupStatus { .. }
                | RequestPacket::PrincipalSetupRun { .. }
                | RequestPacket::ApprovalDecide { .. }
                | RequestPacket::AccessShow { .. }
                | RequestPacket::AccessSet { .. }
                | RequestPacket::AccessUndo { .. }
                | RequestPacket::SecretList { .. }
                | RequestPacket::SecretProvide { .. }
                | RequestPacket::SecretDecline { .. }
                | RequestPacket::SecretDelete { .. }
                | RequestPacket::Browser { .. }
                | RequestPacket::ComputerState { .. }
                | RequestPacket::ComputerResume { .. }
                | RequestPacket::ComputerStop { .. }
                | RequestPacket::ComputerSetup { .. }
                | RequestPacket::TurnChanges { .. }
                | RequestPacket::TurnUndo { .. }
                | RequestPacket::PrincipalLog { .. }
                | RequestPacket::PrincipalLogWatch { .. }
                | RequestPacket::PrincipalAccessGet { .. }
                | RequestPacket::PrincipalAccessSet { .. }
                | RequestPacket::PrincipalSentWatch { .. }
                | RequestPacket::PrincipalExport { .. }
                | RequestPacket::PrincipalImportPreview { .. }
                | RequestPacket::PrincipalImport { .. }
                | RequestPacket::PrincipalGrantPermission { .. }
                | RequestPacket::PrincipalRevokePermission { .. }
                | RequestPacket::PrincipalTransfer { .. }
                | RequestPacket::PrincipalPermissions { .. }
                | RequestPacket::PrincipalSetStatus { .. }
                | RequestPacket::PrincipalRegister { .. }
                | RequestPacket::PrincipalMintInvite { .. }
                | RequestPacket::PrincipalRevokeInvite { .. }
                | RequestPacket::PrincipalCreate { .. }
                | RequestPacket::PrincipalReload { .. }
                | RequestPacket::PrincipalUpdate { .. }
                | RequestPacket::PrincipalRemove { .. }
                | RequestPacket::PrincipalRename { .. }
                | RequestPacket::PrincipalAvatarSet { .. }
                | RequestPacket::AvatarPrepare { .. }
                | RequestPacket::AvatarGet { .. }
        )
    }

    async fn handle(
        &self,
        request: RequestPacket,
        caller: &CallerContext,
        sink: &dyn ResponseSink,
        _peer: &PeerAddr,
    ) -> anyhow::Result<()> {
        let host = &*self.host;

        // The grant/revoke arms need a subject resolved by
        // `AuthenticatedRequest::resolved_subject` before the owned
        // `request` value is destructured by the match. Capture it
        // here while `request` is still accessible.
        let pre_resolved_subject: Option<ActorRef> = match &request {
            RequestPacket::PrincipalGrantPermission { .. }
            | RequestPacket::PrincipalRevokePermission { .. } => Some(request.resolved_subject()),
            _ => None,
        };

        // Take the pre-resolved subject for a grant/revoke arm.
        let take_resolved = |_request_id: u64, _sink: &dyn ResponseSink| {
            let Some(s) = pre_resolved_subject.clone() else {
                unreachable!("take_resolved_subject called for a non-grant/revoke variant")
            };
            async move { Ok::<ActorRef, ()>(s) }
        };

        match request {
            RequestPacket::PrincipalList { request_id } => {
                let principal_manager = host.principal_manager();
                let mut principals = Vec::new();
                for p in principal_manager.list_all().await {
                    principals.push(p.summary_in(principal_manager).await);
                }
                let response = ResponsePacket::PrincipalList {
                    request_id,
                    principals,
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalGet { request_id, name } => {
                let principal_manager = host.principal_manager();
                let principal = match principal_manager.get_by_name(&name).await {
                    Some(p) => Some(p.summary_in(principal_manager).await),
                    None => None,
                };
                let response = ResponsePacket::PrincipalGet {
                    request_id,
                    principal,
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalStop {
                request_id,
                name,
                peer,
                main,
            } => {
                if main {
                    // ADR-104 D5: the owner stops the main session's
                    // turn; the cron engine records the fire as stopped.
                    let response = match owner_principal(host, &name, caller).await {
                        Err(message) => ResponsePacket::Error {
                            request_id,
                            message,
                        },
                        Ok(principal) => {
                            let stopped = principal.main_run.stop();
                            ResponsePacket::Done {
                                request_id,
                                success: stopped,
                                error: (!stopped).then(|| {
                                    format!("no running turn in the main session of peko '{name}'")
                                }),
                            }
                        }
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                handle_principal_stop(request_id, &name, peer, caller, host, sink).await?;
            }

            RequestPacket::PrincipalSetupStatus { request_id, name } => {
                let response = match owner_principal(host, &name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    Ok(principal) => {
                        let schedule = host.path_resolver().cron_schedule(&name);
                        let missing_model = missing_model(host, &principal).await;
                        setup_status(request_id, name, &principal, &schedule, missing_model).await
                    }
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalSetupRun { request_id, name } => {
                let response = match owner_principal(host, &name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    Ok(principal) => {
                        let schedule = host.path_resolver().cron_schedule(&name);
                        let error = setup_run_refusal(&name, &principal, &schedule).await;
                        ResponsePacket::Done {
                            request_id,
                            success: error.is_none(),
                            error,
                        }
                    }
                };
                send_response(sink, response).await?;
            }

            RequestPacket::ApprovalList { request_id, name } => {
                let response = match owner_principal(host, &name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    Ok(principal) => {
                        let manager = host.principal_manager();
                        let mut approvals = Vec::new();
                        for record in crate::principal::policy_gate::pending_requests_for_owner(
                            manager, &principal, None,
                        )
                        .await
                        {
                            approvals.push(approval_info(manager, &record).await);
                        }
                        ResponsePacket::ApprovalList {
                            request_id,
                            name,
                            approvals,
                        }
                    }
                };
                send_response(sink, response).await?;
            }

            RequestPacket::AccessShow {
                request_id,
                principal_name,
                actor,
            } => {
                let response = match owner_principal(host, &principal_name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    Ok(principal) => {
                        let access =
                            crate::security::access::Access::load(&principal.workspace_path);
                        let sessions = principal.memory.sessions_dir();
                        let matrix = match (actor, host.principal_manager().channel_port()) {
                            (Some(actor), Some(port)) => {
                                crate::tools::builtin::access::column_view(
                                    &port, &sessions, &access, &actor, None,
                                )
                            }
                            _ => crate::tools::builtin::access::matrix_view(&sessions, &access),
                        };
                        ResponsePacket::AccessShown {
                            request_id,
                            principal_name,
                            matrix,
                        }
                    }
                };
                send_response(sink, response).await?;
            }

            RequestPacket::AccessSet {
                request_id,
                principal_name,
                changes,
                confirm,
            } => {
                let response = match owner_principal(host, &principal_name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    // ADR-134 D11: who may do what is changed on the
                    // owner's own computer, not with an API key.
                    Ok(_) if !caller.is_terminal() => ResponsePacket::Error {
                        request_id,
                        message: "[forbidden] access changes are made on this computer, not \
                                  with an API key"
                            .into(),
                    },
                    Ok(principal) => {
                        use crate::tools::builtin::AccessTool;
                        let workspace = &principal.workspace_path;
                        let sessions = principal.memory.sessions_dir();
                        let parsed = AccessTool::parse_changes(
                            &serde_json::json!({ "changes": changes }),
                            workspace,
                            &sessions,
                        );
                        match parsed.map_err(|e| e.to_string()).and_then(|changes| {
                            let mut outcome = crate::security::access_edit::owner_set(
                                workspace, &sessions, &changes, confirm,
                            )?;
                            let absent = AccessTool::absent(&changes, workspace, &sessions);
                            if !absent.is_empty() {
                                let absent = absent.trim_end_matches('.');
                                outcome.summary.push_str(&format!(".{absent}"));
                            }
                            Ok(outcome)
                        }) {
                            Ok(outcome) => ResponsePacket::AccessSetResult {
                                request_id,
                                principal_name,
                                applied: outcome.applied,
                                summary: outcome.summary,
                                risks: outcome.risks,
                                needs_confirm: outcome.needs_confirm,
                            },
                            Err(e) => ResponsePacket::Error {
                                request_id,
                                message: format!("[bad_request] {e}"),
                            },
                        }
                    }
                };
                send_response(sink, response).await?;
            }

            RequestPacket::AccessUndo {
                request_id,
                principal_name,
                id,
            } => {
                let response = match owner_principal(host, &principal_name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    Ok(_) if !caller.is_terminal() => ResponsePacket::Error {
                        request_id,
                        message: "[forbidden] access changes are made on this computer, not \
                                  with an API key"
                            .into(),
                    },
                    Ok(principal) => {
                        let log = crate::security::access_edit::local_file(
                            &principal.memory.sessions_dir(),
                            crate::security::access_edit::LOG_FILE,
                        );
                        match crate::security::access_edit::undo(
                            &principal.workspace_path,
                            &log,
                            id.as_deref(),
                        ) {
                            Ok(summary) => ResponsePacket::AccessSetResult {
                                request_id,
                                principal_name,
                                applied: None,
                                summary: format!("Undone: {summary}"),
                                risks: Vec::new(),
                                needs_confirm: false,
                            },
                            Err(e) => ResponsePacket::Error {
                                request_id,
                                message: format!("[bad_request] {e}"),
                            },
                        }
                    }
                };
                send_response(sink, response).await?;
            }

            RequestPacket::ApprovalDecide {
                request_id,
                name,
                id,
                approve,
                always,
            } => {
                use crate::principal::policy_gate::{decide_request, Decision};
                let decision = if approve {
                    Decision::Approve { always }
                } else {
                    Decision::Deny
                };
                // ADR-134 D11: who may do what is decided on the owner's own
                // computer or phone, not by a service holding an HTTP key.
                let refused_key = id.starts_with(crate::security::access_edit::REQUEST_ID_PREFIX)
                    && !caller.is_terminal();
                let response = match owner_principal(host, &name, caller).await {
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                    Ok(_) if refused_key => ResponsePacket::Error {
                        request_id,
                        message: "[forbidden] access changes are decided in Peko Chat, on \
                                  your phone, or with `peko approve` on this computer, not \
                                  with an API key"
                            .into(),
                    },
                    Ok(principal) => {
                        match decide_request(host.principal_manager(), &principal, &id, decision)
                            .await
                        {
                            Ok(message) => ResponsePacket::ApprovalDecided {
                                request_id,
                                id,
                                approved: approve,
                                message,
                            },
                            Err(e) => ResponsePacket::Error {
                                request_id,
                                message: format!("[bad_request] {e}"),
                            },
                        }
                    }
                };
                send_response(sink, response).await?;
            }

            request @ (RequestPacket::TurnChanges { .. } | RequestPacket::TurnUndo { .. }) => {
                let request_id = request.request_id();
                let response = handle_turn_request(host, request, caller)
                    .await
                    .unwrap_or_else(|message| ResponsePacket::Error {
                        request_id,
                        message,
                    });
                send_response(sink, response).await?;
            }

            RequestPacket::Browser {
                request_id,
                name,
                verb,
                args,
            } => {
                let response = handle_browser_request(host, &name, &verb, &args, caller)
                    .await
                    .map_or_else(
                        |message| ResponsePacket::Error {
                            request_id,
                            message,
                        },
                        |body| ResponsePacket::BrowserResult { request_id, body },
                    );
                send_response(sink, response).await?;
            }

            request @ (RequestPacket::ComputerState { .. }
            | RequestPacket::ComputerResume { .. }
            | RequestPacket::ComputerStop { .. }
            | RequestPacket::ComputerSetup { .. }) => {
                let request_id = request.request_id();
                let response = handle_computer_request(host, &request, caller)
                    .await
                    .map_or_else(
                        |message| ResponsePacket::Error {
                            request_id,
                            message,
                        },
                        |body| ResponsePacket::ComputerResult { request_id, body },
                    );
                send_response(sink, response).await?;
            }

            request @ (RequestPacket::SecretList { .. }
            | RequestPacket::SecretProvide { .. }
            | RequestPacket::SecretDecline { .. }
            | RequestPacket::SecretDelete { .. }) => {
                let request_id = request.request_id();
                let response = handle_secret_request(host, request, caller)
                    .await
                    .unwrap_or_else(|message| ResponsePacket::Error {
                        request_id,
                        message,
                    });
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalSend {
                request_id,
                name,
                message,
                override_model,
                attachments,
                send_as,
                answers,
                reply_to,
                about,
            } => {
                // ADR-134 D10: words that came with an `owner` API key are
                // marked, so they cannot widen access without a card.
                let via = caller.is_owner_key().then(|| "http".to_string());
                crate::principal::child_turns::INGRESS_VIA
                    .scope(
                        via,
                        run_principal_send(
                            request_id,
                            caller,
                            &name,
                            message,
                            attachments,
                            answers,
                            reply_to,
                            about,
                            override_model,
                            send_as,
                            host,
                            sink,
                            PrincipalSendResponseKind::OneShot,
                        ),
                    )
                    .await?;
            }

            RequestPacket::PrincipalSendStream {
                request_id,
                name,
                message,
                override_model,
                attachments,
                send_as,
                answers,
                reply_to,
                about,
            } => {
                // ADR-134 D10: words that came with an `owner` API key are
                // marked, so they cannot widen access without a card.
                let via = caller.is_owner_key().then(|| "http".to_string());
                crate::principal::child_turns::INGRESS_VIA
                    .scope(
                        via,
                        run_principal_send(
                            request_id,
                            caller,
                            &name,
                            message,
                            attachments,
                            answers,
                            reply_to,
                            about,
                            override_model,
                            send_as,
                            host,
                            sink,
                            PrincipalSendResponseKind::Streaming,
                        ),
                    )
                    .await?;
            }

            RequestPacket::PrincipalLog {
                request_id,
                name,
                peer,
                limit,
                since_secs,
                cursor,
                query,
                author,
            } => {
                let caller_subject = caller.subject();
                let response = match read_principal_log(
                    host,
                    &name,
                    peer,
                    limit,
                    since_secs,
                    cursor,
                    query,
                    author,
                    caller_subject,
                    caller.is_operator(),
                    crate::ipc::send_response::items_budget(sink),
                )
                .await
                {
                    Ok(resp) => ResponsePacket::PrincipalLog {
                        request_id,
                        name: resp.name,
                        peer: resp.peer,
                        messages: resp.messages,
                        next_cursor: resp.next_cursor,
                        has_more: resp.has_more,
                        run_failure: run_failure_info(resp.run_failure, resp.parked),
                        channel: resp.channel,
                    },
                    Err(PrincipalLogError::NotFound(msg)) => ResponsePacket::Error {
                        request_id,
                        message: format!("[not_found] {msg}"),
                    },
                    Err(PrincipalLogError::Forbidden(msg)) => ResponsePacket::Error {
                        request_id,
                        message: format!("[forbidden] {msg}"),
                    },
                    Err(PrincipalLogError::BadCursor(msg)) => ResponsePacket::Error {
                        request_id,
                        message: format!("[bad_cursor] {msg}"),
                    },
                    Err(PrincipalLogError::Internal(msg)) => ResponsePacket::Error {
                        request_id,
                        message: format!("[internal_error] {msg}"),
                    },
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalAccessGet { request_id, name } => {
                let response = access::get(request_id, &name, caller, host).await;
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalAccessSet {
                request_id,
                name,
                visitors,
                people,
                revision,
            } => {
                let revision = revision.as_deref();
                let response = access::set(
                    request_id, &name, &visitors, &people, revision, caller, host,
                )
                .await;
                send_response(sink, response).await?;
            }
            RequestPacket::PrincipalSentWatch {
                request_id,
                name,
                since,
            } => {
                sent_watch::handle_principal_sent_watch(
                    request_id, &name, since, caller, host, sink,
                )
                .await?;
            }

            RequestPacket::PrincipalLogWatch {
                request_id,
                name,
                peer,
                since_cursor,
            } => {
                handle_principal_log_watch(
                    request_id,
                    &name,
                    peer,
                    since_cursor,
                    caller,
                    host,
                    sink,
                )
                .await?;
            }

            RequestPacket::PrincipalExport {
                request_id,
                name,
                output,
                // ADR-056: exports are always full-existence snapshots;
                // legacy `include_sessions` / `full_snapshot` /
                // `with_extensions` fields from older CLIs are ignored.
                ..
            } => match export_principal_package(host, &name, output.clone()).await {
                Ok(output_path) => {
                    let response = ResponsePacket::PrincipalExported {
                        request_id,
                        name,
                        output_path: output_path.display().to_string(),
                    };
                    send_response(sink, response).await?;
                }
                Err(e) => {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("Export failed: {e}"),
                    };
                    send_response(sink, response).await?;
                }
            },

            RequestPacket::PrincipalImportPreview {
                request_id,
                file_path,
                name,
                force,
                rotate_keys,
            } => {
                match preview_principal_import(
                    host,
                    std::path::Path::new(&file_path),
                    name.clone(),
                    force,
                    rotate_keys,
                )
                .await
                {
                    Ok(preview) => {
                        let response = ResponsePacket::PrincipalImportPreviewed {
                            request_id,
                            name: preview.name,
                            version: preview.version,
                            did: preview.did,
                            description: preview.description,
                            agents: preview.agents,
                            inventory: preview.inventory,
                            manifest_checksum: preview.manifest_checksum,
                            validation_errors: preview.validation_errors,
                            validation_warnings: preview.validation_warnings,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Import preview failed: {e}"),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            RequestPacket::PrincipalImport {
                request_id,
                file_path,
                name,
                force,
                expected_manifest_checksum,
                rotate_keys,
            } => {
                // The `name` field is the caller's chosen rename for an
                // imported principal; it flows into filesystem paths
                // downstream. Reject path-traversal spellings early so we
                // never touch the filesystem with bad input. The unpackager
                // re-validates for defense in depth (and also covers the
                // manifest-declared principal name).
                if let Some(ref proposed) = name {
                    use crate::common::identifiers::validate_agent_name;
                    if let Err(e) = validate_agent_name(proposed) {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("[unsafe_name] invalid peko name: {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                }
                match import_principal_package(
                    host,
                    caller,
                    std::path::Path::new(&file_path),
                    name.clone(),
                    force,
                    expected_manifest_checksum,
                    rotate_keys,
                )
                .await
                {
                    Ok(result) => {
                        let note = match result.registered_as {
                            Some(exposure) => {
                                Some(bring_imported_online(host, &result.name, exposure).await)
                            }
                            None => None,
                        };
                        let response = ResponsePacket::PrincipalImported {
                            request_id,
                            name: result.name,
                            config_path: result.config_path.display().to_string(),
                            note,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Import failed: {e}"),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            RequestPacket::PrincipalGrantPermission {
                request_id,
                name,
                permission,
                ..
            } => {
                // Validate name at the IPC boundary so a hostile caller can't
                // reach `update_config(&name, …)` with a path-traversal spelling.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let subject = match take_resolved(request_id, sink).await {
                    Ok(s) => s,
                    Err(()) => return Ok(()),
                };

                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let caller_subject = caller.subject();
                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalGrantPermission denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                // ADR-113 D1: `trusted` is retired. What someone reaches
                // is their section of ACCESS.toml.
                if permission == Permission::Trusted {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: TRUSTED_RETIRED.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                // ADR-066 D9: ownership gate — `update_config`
                // rewrites `peko.toml`, so the actor must own
                // this principal (or be the operator). The tier gate
                // fires inside `shared_config_write_for_name` via
                // `for_caller(caller)` in `authority_for`.
                drop(config);
                if let Err(e) = host
                    .authority_for(caller)
                    .shared_config_write_for_name(&name)
                    .await
                {
                    warn!("PrincipalGrantPermission write denied: {e}");
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[permission_denied] {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let grant = PermissionGrant {
                    subject: subject.clone(),
                    permission: permission.clone(),
                    granted_at: Utc::now().to_rfc3339(),
                    granted_by: caller_subject,
                };

                match host
                    .principal_manager()
                    .update_config(&name, |config| config.permissions.push(grant))
                    .await
                {
                    Ok(_) => {
                        let response = ResponsePacket::PrincipalPermissionGranted {
                            request_id,
                            name,
                            subject,
                            permission,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: e.to_string(),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            RequestPacket::PrincipalTransfer {
                request_id,
                name,
                owner,
            } => {
                let response = match transfer_principal(host, caller, &name, owner).await {
                    Ok(Transfer::Done(owner)) => ResponsePacket::PrincipalOwnerTransferred {
                        request_id,
                        name,
                        owner,
                    },
                    Ok(Transfer::Offered(message)) => ResponsePacket::PrincipalTransferOffered {
                        request_id,
                        name,
                        message,
                    },
                    Err(e) => ResponsePacket::Error {
                        request_id,
                        message: e.to_string(),
                    },
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalRevokePermission {
                request_id,
                name,
                permission,
                ..
            } => {
                // Validate name at the IPC boundary so a hostile caller can't
                // reach `update_config(&name, …)` with a path-traversal spelling.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let subject = match take_resolved(request_id, sink).await {
                    Ok(s) => s,
                    Err(()) => return Ok(()),
                };

                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalRevokePermission denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                drop(config);

                match host
                    .principal_manager()
                    .update_config(&name, |config| {
                        config.permissions.retain(|g| {
                            !(g.subject == subject && g.permission.covers(&permission))
                        });
                    })
                    .await
                {
                    Ok(_) => {
                        let response = ResponsePacket::PrincipalPermissionRevoked {
                            request_id,
                            name,
                            subject,
                            permission,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: e.to_string(),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            RequestPacket::PrincipalPermissions { request_id, name } => {
                // Validate name at the IPC boundary for consistency with the
                // other principal-name arms. Read-only, but still flows into
                // `load_principal(host, &name)`.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ViewSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalPermissions denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                let permissions = config.permissions.clone();
                drop(config);

                let response = ResponsePacket::PrincipalPermissions {
                    request_id,
                    permissions,
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalSetStatus {
                request_id,
                name,
                status,
            } => {
                // Validate name at the IPC boundary so a hostile caller can't
                // reach `principal_manager().update_config(&name, …)` with a
                // path-traversal spelling. The manager joins `name` into
                // `config_dir/principals/<name>/peko.toml`.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                use crate::principal::config::Status;
                let status_enum = match status.as_str() {
                    "online" => Status::Online,
                    "offline" => Status::Offline,
                    "busy" => Status::Busy,
                    "error" => Status::Error,
                    other => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!(
                                "Invalid status '{other}'. Expected: online, offline, busy, error"
                            ),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                // ADR-066 D9: ownership gate — `update_config`
                // rewrites `peko.toml`, so the actor must own
                // this principal (or be the operator).
                if let Err(e) = host
                    .authority_for(caller)
                    .shared_config_write_for_name(&name)
                    .await
                {
                    warn!("PrincipalSetStatus write denied: {e}");
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[permission_denied] {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                match host
                    .principal_manager()
                    .update_config(&name, |config| {
                        config.status = Some(status_enum.clone());
                    })
                    .await
                {
                    Ok(_) => {
                        if let Some(dispatcher) = host.tunnel_dispatcher().await {
                            if let Err(e) = dispatcher
                                .set_instance_status(&name, status_enum.into())
                                .await
                            {
                                warn!(
                                    principal = %name,
                                    "Failed to publish PrincipalSetStatus to hub: {e}"
                                );
                            }
                        }
                        let response = ResponsePacket::PrincipalStatusUpdated {
                            request_id,
                            name,
                            status,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Failed to persist status: {e}"),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            RequestPacket::PrincipalRegister {
                request_id,
                name,
                exposure,
            } => {
                // Validate name at the IPC boundary so a hostile caller can't
                // reach `principal_manager().update_config(&name, …)` with a
                // path-traversal spelling.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                use peko_auth::Exposure;
                let exposure_enum = match exposure.as_str() {
                    "local_only" => Exposure::LocalOnly,
                    "private" => Exposure::Private,
                    "public" => Exposure::Public,

                    other => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!(
                                "Invalid exposure '{other}'. Expected: local_only, private, public"
                            ),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                // ADR-066 D9: ownership gate.
                if let Err(e) = host
                    .authority_for(caller)
                    .shared_config_write_for_name(&name)
                    .await
                {
                    warn!("PrincipalRegister write denied: {e}");
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[permission_denied] {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let result = match host.tunnel_dispatcher().await {
                    Some(dispatcher) => {
                        dispatcher
                            .register_principal(&name, exposure_enum.into())
                            .await
                    }
                    None if exposure_enum == peko_auth::Exposure::LocalOnly => {
                        let principal = host
                            .principal_manager()
                            .get_by_name(&name)
                            .await
                            .expect("validated principal");
                        let profile = host
                            .principal_manager()
                            .channel_port()
                            .expect("actor registry")
                            .actor_info(&ActorRef::from(&principal.id))
                            .await;
                        if profile.hub_id.is_some() {
                            Err(anyhow::anyhow!(
                                "Reconnect to PekoHub to unregister this peko"
                            ))
                        } else {
                            host.principal_manager()
                                .update_config(&name, |c| {
                                    c.exposure = peko_auth::Exposure::LocalOnly
                                })
                                .await
                                .map(|_| None)
                                .map_err(Into::into)
                        }
                    }
                    None => Err(anyhow::anyhow!(
                        "Hub registration requires a connected tunnel"
                    )),
                };
                let response = match result {
                    Ok(hub_id) => {
                        let principal = host
                            .principal_manager()
                            .get_by_name(&name)
                            .await
                            .expect("registered principal");
                        ResponsePacket::PrincipalRegistrationUpdated {
                            request_id,
                            name,
                            local_id: principal.id.0.clone(),
                            hub_id,
                            exposure,
                        }
                    }
                    Err(e) => ResponsePacket::Error {
                        request_id,
                        message: e.to_string(),
                    },
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalMintInvite {
                request_id,
                name,
                scope,
                ttl_secs,
            } => {
                // PR #11: mint a signed invite token against this
                // runtime's `runtime_signing_key`. The caller must hold
                // ManageSettings on the resource (same authorization
                // as PrincipalGrantPermission — minting a token is a
                // privileged operation, not a public chat action).
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalMintInvite denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                // Pull the principal's stable DID from the config so
                // the verifier can disambiguate by DID as well as
                // name. Falls back to the runtime's display name
                // when the principal hasn't been assigned a DID yet
                // (the runtime derives one lazily on first announce).
                let principal_did = config
                    .did
                    .as_ref()
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| name.clone());

                let owner_subject = config.owner.clone();
                drop(config);

                // Bound the TTL so a caller can't mint a token that
                // lives forever. 30 days is the upper limit — beyond
                // that, the daemon should refuse and the CLI should
                // prompt the user to re-mint.
                let bounded_ttl = ttl_secs.min(crate::tunnel::invite_token::MAX_INVITE_TTL_SECS);

                // ADR-078: trust is consent for one named actor. An
                // invite is redeemable by whoever holds it, so it can
                // never carry the consent bit.
                if scope.contains(&peko_auth::Permission::Trusted) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: TRUSTED_RETIRED.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                let exp = chrono::Utc::now() + chrono::Duration::seconds(bounded_ttl as i64);

                let claims = crate::tunnel::InviteClaims {
                    principal_did,
                    principal_name: name.clone(),
                    owner_subject,
                    scope: scope.clone(),
                    exp,
                    jti: uuid::Uuid::new_v4(),
                };

                let minted =
                    crate::tunnel::invite_token::mint_token(&host.runtime_signing_key(), &claims);

                // Forward the share URL through the pekohub
                // base URL — the CLI / desktop renders the URL
                // directly. The token itself is embedded in the
                // query string so the recipient can paste the
                // whole thing into a browser.
                let url = format!(
                    "{}/p/{}/{}?token={}",
                    host.pekohub_base_url(),
                    crate::tunnel::did_key::verifying_key_to_did_key(
                        &host.runtime_signing_key().verifying_key(),
                    ),
                    name,
                    minted.token,
                );

                let response = ResponsePacket::PrincipalInviteMinted {
                    request_id,
                    name,
                    token: minted.token,
                    url,
                    claims: minted.claims,
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalRevokeInvite {
                request_id,
                name,
                jti,
            } => {
                // PR #11: revoke a previously-minted invite token.
                // The caller must hold ManageSettings (same as
                // mint). The `jti` is the UUID string from the
                // MintedInvite.claims.jti. Idempotent — revoking an
                // unknown `jti` succeeds and removes nothing.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalRevokeInvite denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                drop(config);

                let parsed_jti = match uuid::Uuid::parse_str(&jti) {
                    Ok(u) => u,
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Invalid jti (expected UUID): {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                if let Err(e) = host.invite_revocation_set().revoke(parsed_jti).await {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("The invite was not revoked for good: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                let response = ResponsePacket::PrincipalInviteRevoked {
                    request_id,
                    name,
                    jti,
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalCreate {
                request_id,
                name,
                description,
                model_id,
                seed,
                seed_path,
                seed_from,
                accept_setup,
            } => {
                use crate::common::identifiers::validate_agent_name;

                // 1. Validate the name first so we never touch the
                //    filesystem with bad input.
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                // Its bio: blank leaves it for the peko to write.
                let description = match description
                    .as_deref()
                    .map(crate::principal::config::validate_description)
                    .transpose()
                {
                    Ok(description) => description.flatten(),
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("[bad_request] {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                // ADR-127 D10: where the seed came from, for its origin.
                // A file the engine read is that file; otherwise what the
                // client says.
                let seed_source = match (&seed, &seed_path) {
                    (None, Some(path)) => {
                        crate::principal::seed::OriginSource::File { path: path.clone() }
                    }
                    _ => crate::principal::seed::OriginSource::named(seed_from.as_deref()),
                };
                // A seed too large for one request comes as a path on
                // this computer, which only an operator may have read.
                let seed = match (seed, seed_path) {
                    (Some(seed), _) => Some(seed),
                    (None, None) => None,
                    (None, Some(path)) => match read_seed_file(caller, &path).await {
                        Ok(text) => Some(text),
                        Err(e) => {
                            let response = ResponsePacket::Error {
                                request_id,
                                message: format!("[invalid_seed] {e}"),
                            };
                            send_response(sink, response).await?;
                            return Ok(());
                        }
                    },
                };
                let seed_text = seed.clone();
                // A seed (ADR-060) is checked before anything is written.
                let seed = match seed.as_deref().map(crate::principal::seed::parse_seed) {
                    Some(Ok(seed)) => Some(seed),
                    Some(Err(e)) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("[invalid_seed] {e:#}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                    None => None,
                };
                // ADR-104: setup steps run commands as the owner's OS
                // user on the peko's first turn, so the person accepts
                // them first. Nothing is written until they have.
                if let Some(refusal) = setup_refusal(seed.as_ref(), accept_setup) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: refusal,
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                // ADR-066 D9: ownership gate. The peko doesn't exist
                // yet, so the name-keyed variant is used. The operator
                // may create pekos; a peko may not create other pekos
                // (fail closed).
                if let Err(e) = host
                    .authority_for(caller)
                    .shared_roles_dir_write_for_name(&name)
                    .await
                {
                    warn!("PrincipalCreate write denied: {e}");
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[permission_denied] {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                // ADR-105: the one place a peko is created. It lays down
                // the folder, registers the peko, and schedules its
                // first turn. The caller owns it.
                let new = crate::principal::provision::NewPeko {
                    name: name.clone(),
                    owner: caller.subject().clone(),
                    model_id,
                    description,
                    seed,
                    seed_text,
                    seed_source,
                };
                let created = crate::principal::provision::provision(
                    host.principal_manager(),
                    &host.path_resolver(),
                    new,
                )
                .await;
                match created {
                    Ok(principal) => {
                        // ADR-127 D10: the creation, with the digest of
                        // the seed it grew from.
                        if let Some(observability) = host.observability() {
                            let origin =
                                crate::principal::seed::read_origin(&principal.workspace_path)
                                    .ok()
                                    .flatten()
                                    .map(|(info, _)| info);
                            let details = serde_json::json!({
                                "peko": name,
                                "seed_digest": origin.as_ref().map(|o| o.digest.clone()),
                                "seed_source": origin.as_ref().map(|o| o.source.clone()),
                            });
                            if let Err(e) = observability
                                .audit_with_caller(
                                    Some(&caller.subject()),
                                    "principal.created",
                                    None,
                                    details,
                                )
                                .await
                            {
                                warn!("could not audit the creation of {name}: {e:#}");
                            }
                        }
                        let summary = principal.summary_in(host.principal_manager()).await;
                        let response = ResponsePacket::PrincipalCreated {
                            request_id,
                            principal: summary,
                        };
                        send_response(sink, response).await?;
                        // A peko made here is private: on a signed-in
                        // computer it goes on PekoHub now, so your other
                        // computers reach it (only you and its contacts
                        // can). Unregistered, the tunnel's next ready
                        // does it.
                        if let Some(dispatcher) = host.tunnel_dispatcher().await {
                            tokio::spawn(
                                async move { dispatcher.register_pending_principals().await },
                            );
                        }
                    }
                    Err(e) => {
                        // `Manager::create` surfaces AlreadyExists with
                        // the literal string `"already exists"`; we
                        // pass the full message through so the caller
                        // can match on it. A more structured error
                        // variant would be a follow-up.
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("principal_create failed: {e}"),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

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
                // Validate name at the IPC boundary so a hostile caller can't
                // reach `load_principal(host, &name)` / `update_config(&name, …)`
                // with a path-traversal spelling.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                use crate::principal::config::{Exposure, Status};

                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalUpdate denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                // ADR-066 D9: ownership gate. Sits below the
                // `Permission::ManageSettings` PekoHub ACL check —
                // both layers must pass.
                // ADR-066 D9: ownership gate.
                drop(config);
                if let Err(e) = host
                    .authority_for(caller)
                    .shared_config_write_for_name(&name)
                    .await
                {
                    warn!("PrincipalUpdate write denied: {e}");
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[permission_denied] {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                // Validate supplied enum strings before touching config.
                let status_enum = match status {
                    None => None,
                    Some(s) if s.is_empty() => Some(None),
                    Some(s) => match s.as_str() {
                        "online" => Some(Some(Status::Online)),
                        "offline" => Some(Some(Status::Offline)),
                        "busy" => Some(Some(Status::Busy)),
                        "error" => Some(Some(Status::Error)),
                        other => {
                            let response = ResponsePacket::Error {
                                request_id,
                                message: format!(
                                    "Invalid status '{other}'. Expected: online, offline, busy, error"
                                ),
                            };
                            send_response(sink, response).await?;
                            return Ok(());
                        }
                    },
                };
                let exposure_enum = match exposure {
                    None => None,
                    Some(s) => match s.as_str() {
                        "local_only" => Some(Exposure::LocalOnly),
                        "private" => Some(Exposure::Private),
                        "public" => Some(Exposure::Public),
                        other => {
                            let response = ResponsePacket::Error {
                                request_id,
                                message: format!(
                                    "Invalid exposure '{other}'. Expected: local_only, private, public"
                                ),
                            };
                            send_response(sink, response).await?;
                            return Ok(());
                        }
                    },
                };

                // The bio: `Some(None)` clears it; `None` leaves it.
                let description = match description
                    .as_deref()
                    .map(crate::principal::config::validate_description)
                {
                    None => None,
                    Some(Ok(description)) => Some(description),
                    Some(Err(e)) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("[bad_request] {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                // `Some(None)` clears the avatar; `None` leaves it.
                let avatar = match avatar
                    .as_deref()
                    .map(crate::principal::config::validate_avatar)
                {
                    None => None,
                    Some(Ok(avatar)) => Some(avatar),
                    Some(Err(e)) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("[bad_request] {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                // ADR-142 D7: `Some(None)` goes back to the handle.
                let display_name = match display_name
                    .as_deref()
                    .map(crate::principal::config::validate_display_name)
                {
                    None => None,
                    Some(Ok(display_name)) => Some(display_name),
                    Some(Err(e)) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("[bad_request] {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                // ADR-137 D3: a picture is set with `principal_avatar_set`;
                // naming one here only goes back to the one it keeps.
                if let Some(Some(value)) = &avatar {
                    if let Some(hash) = crate::principal::avatar::hash_in(value) {
                        if crate::principal::avatar::load(&principal.workspace_path, hash).is_none()
                        {
                            let response = ResponsePacket::Error {
                                request_id,
                                message: "[bad_request] this peko has no such picture; upload it with principal_avatar_set"
                                    .into(),
                            };
                            send_response(sink, response).await?;
                            return Ok(());
                        }
                    }
                }
                // Any other avatar retires the peko's picture once saved.
                let drop_picture = matches!(
                    &avatar,
                    Some(value) if value
                        .as_deref()
                        .and_then(crate::principal::avatar::hash_in)
                        .is_none()
                );
                let avatar_changed =
                    avatar.is_some() || display_name.is_some() || description.is_some();
                let model_changed = preferred_model_id.is_some();
                match host
                    .principal_manager()
                    .update_config(&name, |config| {
                        if let Some(description) = description {
                            config.identity.description = description;
                        }
                        if let Some(display_name) = display_name {
                            config.identity.display_name = display_name;
                        }
                        if let Some(avatar) = avatar {
                            config.identity.avatar = avatar;
                        }
                        if let Some(status) = status_enum {
                            config.status = status;
                        }
                        if let Some(exposure) = exposure_enum {
                            config.exposure = exposure;
                        }
                        if let Some(model_id) = preferred_model_id {
                            config.preferred_model_id = Some(model_id);
                        }
                    })
                    .await
                {
                    Ok(principal) => {
                        if drop_picture {
                            if let Err(e) =
                                crate::principal::avatar::clear(&principal.workspace_path)
                            {
                                warn!(principal = %name, "old picture not removed: {e}");
                            }
                        }
                        // A first turn that failed for want of a model
                        // runs again with the new one, not at the next boot.
                        if model_changed {
                            let schedule = host.path_resolver().cron_schedule(&name);
                            if rearm_first_turn(&principal, &schedule).await {
                                tracing::info!(principal = %name, "model changed: first turn scheduled again");
                            }
                        }
                        // Best-effort publish status/exposure changes to
                        // the hub when a tunnel dispatcher is active.
                        if let Some(dispatcher) = host.tunnel_dispatcher().await {
                            let (status_opt, exposure_opt) = {
                                let config = principal.config.read().await;
                                (config.status, config.exposure)
                            };
                            if let Some(status) = status_opt {
                                let _ = dispatcher.set_instance_status(&name, status.into()).await;
                            }
                            let _ = dispatcher
                                .set_instance_exposure(&name, exposure_opt.into())
                                .await;
                            // Hub shows the avatar, the display name and the
                            // bio with the profile; an unregistered peko announces
                            // nothing.
                            if avatar_changed {
                                if let Err(e) = dispatcher.announce_single_instance(&name).await {
                                    warn!(principal = %name, "re-announce after a profile change failed: {e}");
                                }
                            }
                        }
                        let response = ResponsePacket::PrincipalUpdated {
                            request_id,
                            principal: principal.summary_in(host.principal_manager()).await,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Failed to update peko: {e}"),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            RequestPacket::PrincipalReload { request_id, name } => {
                // Load (or confirm already loaded) a principal that
                // exists on disk into the daemon's manager. Used by
                // `peko principal create` against a running daemon:
                // the CLI materializes the workspace locally, then the
                // daemon must know the principal for the cron engine
                // (`all_schedulers` walks the loaded set) to drive its
                // genesis jobs.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                let config_path = host
                    .path_resolver()
                    .principal_layout(&name)
                    .shared
                    .config_file;
                if !config_path.exists() {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("Peko '{}' not found", name),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                // Owner gate from the on-disk config — the principal
                // may not be loaded yet, so `load_principal` is not
                // usable here. Same ManageSettings bar as Remove.
                let config_str = match tokio::fs::read_to_string(&config_path).await {
                    Ok(s) => s,
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("read peko.toml: {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };
                let parsed: crate::principal::PrincipalConfig = match toml::from_str(&config_str) {
                    Ok(c) => c,
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("parse peko.toml: {e}"),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };
                let resource = principal_resource(&parsed);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalReload denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }

                // Idempotent: `load` returns the existing principal
                // when the name is already registered.
                match host.principal_manager().load(&config_path).await {
                    Ok(_) => {
                        tracing::info!("PrincipalReload: '{}' available to the daemon", name);
                        let response = ResponsePacket::PrincipalLoaded {
                            request_id,
                            name,
                            loaded: true,
                        };
                        send_response(sink, response).await?;
                        // A peko `peko create` made on a signed-in computer
                        // goes on PekoHub now, as one the app makes does,
                        // rather than at the tunnel's next connect.
                        if let Some(dispatcher) = host.tunnel_dispatcher().await {
                            tokio::spawn(
                                async move { dispatcher.register_pending_principals().await },
                            );
                        }
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("load peko '{}': {e}", name),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }
            RequestPacket::PrincipalAvatarSet {
                request_id,
                name,
                image,
            } => {
                avatar::set(host, caller, sink, request_id, name, image).await?;
            }
            RequestPacket::AvatarPrepare { request_id, image } => {
                avatar::prepare(caller, sink, request_id, image).await?;
            }
            RequestPacket::AvatarGet {
                request_id,
                hash,
                name,
                principal_did,
                runtime_id,
                hub_id,
                public,
            } => {
                let peko = crate::tunnel::AvatarPeko {
                    principal_did,
                    runtime_id,
                    hub_id,
                };
                avatar::get(host, caller, sink, request_id, hash, name, peko, public).await?;
            }
            RequestPacket::PrincipalRename {
                request_id,
                name,
                new_name,
            } => {
                let response = match rename_principal(host, &name, &new_name, caller).await {
                    Ok(principal) => ResponsePacket::PrincipalRenamed {
                        request_id,
                        old_name: name,
                        principal,
                    },
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                };
                send_response(sink, response).await?;
            }

            RequestPacket::PrincipalRemove { request_id, name } => {
                // Validate name before `load_principal` and `manager.remove`.
                // `remove` joins `name` into `config_dir/principals/<name>/`
                // and deletes that subtree; an unsafe name would let a hostile
                // caller delete paths outside the principals directory.
                use crate::common::identifiers::validate_agent_name;
                if let Err(e) = validate_agent_name(&name) {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!("[unsafe_name] invalid peko name: {e}"),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                let principal = match load_principal(host, &name).await {
                    Some(p) => p,
                    None => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Peko '{}' not found", name),
                        };
                        send_response(sink, response).await?;
                        return Ok(());
                    }
                };

                let config = principal.config.read().await;
                let resource = principal_resource(&*config);
                if let Err(denied) = check_permission(
                    &resource,
                    Permission::ManageSettings,
                    &caller.permission_subject(resource.owner()),
                    &*host_keys(host),
                ) {
                    warn!("PrincipalRemove denied: {}", denied);
                    let response = ResponsePacket::Error {
                        request_id,
                        message: denied.to_string(),
                    };
                    send_response(sink, response).await?;
                    return Ok(());
                }
                let online = config.exposure != peko_auth::Exposure::LocalOnly;
                drop(config);

                match host.principal_manager().remove(&name).await {
                    Ok(()) => {
                        // Off PekoHub too: the owner's account would
                        // otherwise keep listing it on this computer, where
                        // their apps saved it back as a peko nothing answers.
                        if online {
                            if let Some(dispatcher) = host.tunnel_dispatcher().await {
                                if !dispatcher.deregister_removed_principal(&name).await {
                                    warn!(principal = %name, "removed while PekoHub is unreachable: it stays listed there, offline");
                                }
                            }
                        }
                        let response = ResponsePacket::PrincipalRemoved {
                            request_id,
                            name,
                            removed: true,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(crate::principal::manager::PrincipalManagerError::NotFound(_)) => {
                        let response = ResponsePacket::PrincipalRemoved {
                            request_id,
                            name,
                            removed: false,
                        };
                        send_response(sink, response).await?;
                    }
                    Err(e) => {
                        let response = ResponsePacket::Error {
                            request_id,
                            message: format!("Failed to remove peko: {e}"),
                        };
                        send_response(sink, response).await?;
                    }
                }
            }

            // `matches()` returned true, so the exhaustive list above
            // covers every owned variant. This arm is unreachable.
            _ => unreachable!("PrincipalHandler::matches allowed an unhandled variant"),
        }

        // Consume the `take_resolved` closure (Copy, so drop is a no-op).
        let _ = take_resolved;
        Ok(())
    }
}

// ─── Helpers (free functions) ─────────────────────────────────────────

/// The principal `name`, when the caller may make its owner's decisions
/// (ADR-078 D7): its owner, or the operator — `ManageSettings`, as for a
/// settings change. The error is the response message.
/// ADR-142: rename a peko, as its owner on this computer, then let the
/// daemon's per-peko parts pick up its new folder and PekoHub its new name.
async fn rename_principal(
    host: &dyn PrincipalHost,
    name: &str,
    new_name: &str,
    caller: &CallerContext,
) -> Result<crate::principal::PrincipalSummary, String> {
    use crate::common::identifiers::validate_agent_name;
    use crate::principal::manager::PrincipalManagerError as E;
    if !caller.is_local() {
        return Err("[permission_denied] a peko is renamed on the computer that runs it".into());
    }
    validate_agent_name(name).map_err(|e| format!("[unsafe_name] invalid peko name: {e}"))?;
    validate_agent_name(new_name)
        .map_err(|e| format!("[bad_request] `{new_name}` can't be a name: {e}"))?;
    let before = owner_principal(host, name, caller).await?;
    // A turn started through this engine (`peko send`, Peko Chat, a
    // conversation's responder) is in the streaming-run registry.
    let running = host
        .streaming_runs()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .any(|run| run.principal_name == name);
    if running {
        return Err(format!(
            "[busy] {name} is working; rename it once it has finished"
        ));
    }
    let id = before.id.clone();
    let manager = host.principal_manager();
    let registered = manager.hub_id_of(&before).await.is_some();
    drop(before);
    let renamed = manager.rename(name, new_name).await.map_err(|e| match e {
        E::NotFound(_) => format!("[not_found] Peko '{name}' not found"),
        E::AlreadyExists(n) => format!("[conflict] a peko called '{n}' already exists here"),
        E::Busy(why) => format!("[busy] {why}"),
        other => format!("[rename_failed] {other}"),
    })?;
    host.principal_renamed(&id).await;
    if registered {
        if let Some(dispatcher) = host.tunnel_dispatcher().await {
            let exposure = renamed.exposure().await;
            if let Err(e) = dispatcher
                .register_principal(new_name, exposure.into())
                .await
            {
                warn!(principal = %new_name, "renamed, but PekoHub wasn't told yet: {e:#}");
            }
        }
    }
    Ok(renamed.summary_in(manager).await)
}

async fn owner_principal(
    host: &dyn PrincipalHost,
    name: &str,
    caller: &CallerContext,
) -> Result<Arc<Principal>, String> {
    let Some(principal) = load_principal(host, name).await else {
        return Err(format!("[not_found] Peko '{name}' not found"));
    };
    let config = principal.config.read().await;
    let resource = principal_resource(&*config);
    check_permission(
        &resource,
        Permission::ManageSettings,
        &caller.permission_subject(resource.owner()),
        &*host_keys(host),
    )
    .map_err(|denied| format!("[forbidden] only the owner decides approvals: {denied}"))?;
    drop(config);
    Ok(principal)
}

/// `turn_changes` / `turn_undo` (ADR-117 D4): the owner's own action,
/// on this computer.
async fn handle_turn_request(
    host: &dyn PrincipalHost,
    request: RequestPacket,
    caller: &CallerContext,
) -> Result<ResponsePacket, String> {
    if !caller.is_local() {
        return Err(
            "[permission_denied] turns are undone on the computer that runs the peko".into(),
        );
    }
    let (RequestPacket::TurnChanges { name, .. } | RequestPacket::TurnUndo { name, .. }) = &request
    else {
        return Err("[bad_request] not a turn request".into());
    };
    let principal = owner_principal(host, name, caller).await?;
    let dispatcher = host.principal_manager().tooling().dispatcher().clone();
    let log = match dispatcher.changes(&principal.id) {
        Some(log) => log,
        None => {
            dispatcher
                .bind_changes(
                    &principal.id,
                    &crate::tools::changes::dir_for_sessions(&principal.memory.sessions_dir()),
                    &principal.workspace_path,
                )
                .map_err(|e| format!("[unavailable] the change log could not be opened: {e:#}"))?;
            dispatcher
                .changes(&principal.id)
                .ok_or_else(|| "[unavailable] the change log could not be opened".to_string())?
        }
    };
    match request {
        RequestPacket::TurnChanges {
            request_id,
            name,
            channel,
            dm,
            peer,
            limit,
        } => {
            let channel = if dm {
                // An unprovisioned DM has no turns.
                let Some(dm) =
                    resolve_log_thread(host, &name, peer, &caller.subject(), caller.is_operator())
                        .await
                        .map_err(|e| format!("[bad_request] {e:?}"))?
                        .channel
                else {
                    return Ok(ResponsePacket::TurnChanges {
                        request_id,
                        name,
                        turns: Vec::new(),
                    });
                };
                Some(dm.to_string())
            } else {
                channel
            };
            let limit = limit.map_or(20, |l| (l as usize).clamp(1, 200));
            let turns = tokio::task::spawn_blocking(move || {
                log.turns(channel.as_deref(), limit)
                    .iter()
                    .map(|t| log.summary(t))
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|e| format!("[internal] {e}"))?;
            Ok(ResponsePacket::TurnChanges {
                request_id,
                name,
                turns,
            })
        }
        RequestPacket::TurnUndo {
            request_id, turn, ..
        } => {
            let shown = Arc::clone(&log);
            let id = turn.clone();
            let undone = tokio::task::spawn_blocking(move || log.undo(&id))
                .await
                .map_err(|e| format!("[internal] {e}"))?
                .map_err(|e| format!("[bad_request] {e}"))?;
            Ok(ResponsePacket::TurnUndone {
                request_id,
                turn,
                restored: undone
                    .restored
                    .iter()
                    .map(|p| shown.shown_path(p))
                    .collect(),
                skipped: undone
                    .skipped
                    .iter()
                    .map(|s| crate::ipc::packet::UndoSkipped {
                        path: shown.shown_path(&s.path),
                        why: s.why.clone(),
                    })
                    .collect(),
            })
        }
        _ => Err("[bad_request] not a turn request".into()),
    }
}

/// `secret_list` / `secret_provide` / `secret_decline` / `secret_delete`
/// (ADR-116 D3): the owner's own action, on this computer only.
async fn handle_secret_request(
    host: &dyn PrincipalHost,
    request: RequestPacket,
    caller: &CallerContext,
) -> Result<ResponsePacket, String> {
    use crate::principal::secret_requests::{self, Target};
    if !caller.is_local() {
        return Err(
            "[permission_denied] secrets are given on the computer that runs the peko".into(),
        );
    }
    let desk = secret_requests::secret_desk()
        .ok_or_else(|| "[unavailable] secrets are not available in this runtime".to_string())?;
    let bad = |e: anyhow::Error| format!("[bad_request] {e}");
    match request {
        RequestPacket::SecretList { request_id, name } => {
            let principal = owner_principal(host, &name, caller).await?;
            let waiting = secret_requests::waiting(&principal)
                .into_iter()
                .map(|r| SecretRequestInfo {
                    secret: r.target.label(),
                    kind: match r.target {
                        Target::Peko { .. } => "peko",
                        Target::Mcp { .. } => "mcp",
                    }
                    .to_string(),
                    id: r.id,
                    why: r.why,
                    created_at: r.created_at.to_rfc3339(),
                    expires_at: r.expires_at.to_rfc3339(),
                })
                .collect();
            Ok(ResponsePacket::SecretList {
                request_id,
                secrets: desk.secret_names(&principal.id.0),
                waiting,
                name,
            })
        }
        RequestPacket::SecretProvide {
            request_id,
            name,
            id,
            value,
        } => {
            let principal = owner_principal(host, &name, caller).await?;
            let value = secrecy::SecretString::from(value.0);
            let message = secret_requests::provide(&desk, &principal, &id, value)
                .await
                .map_err(bad)?;
            Ok(ResponsePacket::SecretDone {
                request_id,
                message,
            })
        }
        RequestPacket::SecretDecline {
            request_id,
            name,
            id,
        } => {
            let principal = owner_principal(host, &name, caller).await?;
            let message = secret_requests::decline(&desk, &principal, &id)
                .await
                .map_err(bad)?;
            Ok(ResponsePacket::SecretDone {
                request_id,
                message,
            })
        }
        RequestPacket::SecretDelete {
            request_id,
            name,
            secret,
        } => {
            let principal = owner_principal(host, &name, caller).await?;
            let message = if desk.delete(&principal.id.0, &secret).map_err(bad)? {
                format!("Deleted {secret} from {name}.")
            } else {
                format!("{name} has no secret {secret}.")
            };
            Ok(ResponsePacket::SecretDone {
                request_id,
                message,
            })
        }
        other => Err(format!(
            "[bad_request] not a secret request: {}",
            other.request_id()
        )),
    }
}

/// `browser` (ADR-119 D6): the owner's own hand on a peko's browser, on
/// this computer. A picture is handed over as a file the app reads.
async fn handle_browser_request(
    host: &dyn PrincipalHost,
    name: &str,
    verb: &str,
    args: &serde_json::Value,
    caller: &CallerContext,
) -> Result<serde_json::Value, String> {
    if !caller.is_local() {
        return Err("[permission_denied] local callers only".into());
    }
    let desk = crate::browser::browser_desk()
        .ok_or_else(|| "[unavailable] the browser is not available in this runtime".to_string())?;
    if matches!(verb, "status" | "install") {
        let started = verb == "install" && desk.found().is_none() && desk.start_install();
        let found = desk.found();
        return Ok(serde_json::json!({
            "available": found.is_some(),
            "source": found.as_ref().map(|f| f.source),
            "path": found.as_ref().map(|f| f.executable.display().to_string()),
            "started": started,
            "install": desk.install_state(),
            "shared": desk.overview().await,
        }));
    }
    // No peko named: the browser the person and their pekos share.
    if name.is_empty() {
        return crate::browser::verbs::handle_shared(&desk, verb, args)
            .await
            .map_err(|e| format!("[bad_request] {e}"));
    }
    let principal = owner_principal(host, name, caller).await?;
    let mut body =
        crate::browser::verbs::handle(&desk, &principal, crate::browser::LOCAL_VIEWER, verb, args)
            .await
            .map_err(|e| format!("[bad_request] {e}"))?;
    if let Some(data) = body.get("data").and_then(serde_json::Value::as_str) {
        let path = crate::browser::write_frame_file(desk.browser_dir(), &principal.id.0, data)
            .map_err(|e| format!("[unavailable] {e}"))?;
        body["path"] = serde_json::json!(path.display().to_string());
        if let Some(body) = body.as_object_mut() {
            body.remove("data");
        }
    }
    Ok(body)
}

/// `computer_*` (ADR-123 D5): the owner's hand on the computer a peko
/// uses — what is happening, **Let it continue**, **Stop**, and the
/// system's grants.
async fn handle_computer_request(
    host: &dyn PrincipalHost,
    request: &RequestPacket,
    caller: &CallerContext,
) -> Result<serde_json::Value, String> {
    if !caller.is_local() {
        return Err("[permission_denied] local callers only".into());
    }
    let desk = crate::computer::computer_desk()
        .ok_or_else(|| "[unavailable] Computer is not available in this runtime".to_string())?;
    let mut body = desk.status();
    match request {
        RequestPacket::ComputerResume { .. } => {
            let resumed = desk.resume().await;
            body = desk.status();
            body["resumed"] = serde_json::json!(resumed.is_some());
        }
        RequestPacket::ComputerStop { .. } => {
            let stopped = desk.stop();
            let mut cancelled = false;
            if let Some(session) = stopped.as_ref().and_then(|s| s.session_id.clone()) {
                let cancel = {
                    let runs_registry = host.streaming_runs();
                    let runs = runs_registry.lock().unwrap_or_else(|e| e.into_inner());
                    runs.get(&session).map(|h| h.cancel.clone())
                };
                if let Some(cancel) = cancel {
                    cancel.cancel();
                    cancelled = true;
                }
            }
            body = desk.status();
            body["stopped"] = serde_json::json!(stopped.map(|s| serde_json::json!({
                "peko": s.peko,
                "principal_id": s.principal_id,
                "session_id": s.session_id,
                "run_cancelled": cancelled,
            })));
        }
        RequestPacket::ComputerSetup { .. } => {
            let platform = std::sync::Arc::clone(desk.platform());
            let opened = tokio::task::spawn_blocking(move || platform.request_permissions())
                .await
                .map_err(|e| format!("[internal] {e}"))?
                .map_err(|e| format!("[unavailable] {e:#}"))?;
            body = desk.status();
            body["opened"] = serde_json::json!(opened);
        }
        _ => {}
    }
    Ok(body)
}

/// An approval request as `approval_list` reports it.
async fn approval_info(
    manager: &PrincipalManager,
    record: &crate::principal::policy_gate::ApprovalRecord,
) -> ApprovalInfo {
    ApprovalInfo {
        id: record.id.clone(),
        actor: record.call.stamp.actor.clone(),
        actor_name: crate::principal::policy_gate::request_actor_name(manager, record).await,
        trust: record.call.stamp.trust.as_str().to_string(),
        summary: crate::principal::policy_gate::request_summary(record),
        reason: record.reason.clone(),
        created_at: record.created_at.to_rfc3339(),
        expires_at: record.expires_at.to_rfc3339(),
        kind: crate::principal::policy_gate::request_kind(record),
        group: crate::principal::policy_gate::request_group(record),
    }
}

/// Server-side handler for `RequestPacket::PrincipalStop`.
///
/// Soft-stops the run bound to the (principal, peer) thread: resolves
/// the peer's standing child session, fires its cancel token (the
/// agentic loop exits at the next iteration boundary), posts a
/// `⏹ stopped by user` marker to the peer's DM channel, and pushes a
/// stop-context note into the session inbox so the NEXT run's
/// first-iteration drain sees it as context (the stopped run's own
/// Gap-2 drain is skipped — cancel ends the turn in the `Err` arm,
/// which never drains).
///
/// Privacy mirrors `peko log` (ADR-042): caller must be the thread's
/// peer or the principal owner, and holds `Chat` on the principal.
/// Idempotent: no in-flight run ⇒ `Done { success: false, error:
/// "no running turn…" }` so the CLI can print a notice and exit 0.
async fn handle_principal_stop(
    request_id: u64,
    name: &str,
    peer: Option<ActorRef>,
    caller: &CallerContext,
    host: &dyn PrincipalHost,
    sink: &dyn ResponseSink,
) -> anyhow::Result<()> {
    // ── Resolve the principal ─────────────────────────────────────
    let Some(principal) = load_principal(host, name).await else {
        let response = ResponsePacket::Error {
            request_id,
            message: format!("[not_found] Peko '{name}' not found"),
        };
        send_response(sink, response).await?;
        return Ok(());
    };

    // ── Permission + privacy (mirrors `read_principal_log`) ───────
    let (owner, permissions, exposure) = {
        let cfg = principal.config.read().await;
        (cfg.owner.clone(), cfg.permissions.clone(), cfg.exposure)
    };
    let resource = Resource::Principal {
        name: name.to_string(),
        owner: owner.clone(),
        permissions,
        exposure,
    };
    let caller_subject = caller.subject();
    if check_permission(
        &resource,
        Permission::Chat,
        &caller.permission_subject(resource.owner()),
        &*host_keys(host),
    )
    .is_err()
    {
        let response = ResponsePacket::Error {
            request_id,
            message: format!(
                "[forbidden] caller '{caller_subject}' lacks Chat permission on peko '{name}'"
            ),
        };
        send_response(sink, response).await?;
        return Ok(());
    }

    // Default is the principal's owner (the owner-root thread), same
    // convention as `PrincipalLog`'s `peer: None`.
    let target_peer = peer.unwrap_or_else(|| caller_subject.clone());
    if !target_peer.is_session_peer() {
        let response = ResponsePacket::Error {
            request_id,
            message: format!("[forbidden] subject '{target_peer}' is not a session peer"),
        };
        send_response(sink, response).await?;
        return Ok(());
    }
    if !caller.is_operator() && caller_subject != target_peer && caller_subject != owner {
        let response = ResponsePacket::Error {
            request_id,
            message: "[forbidden] you can only stop your own conversation; ask the owner to stop on your behalf".to_string(),
        };
        send_response(sink, response).await?;
        return Ok(());
    }

    // ── Resolve the peer child session ────────────────────────────
    // A peer that has never messaged has no child and no run.
    let mut session_manager = peko_session::manager::SessionManager::new()
        .with_sessions_dir_internal(principal.memory.sessions_dir());
    let metas = session_manager
        .list_all_sessions(false)
        .await
        .map_err(|e| anyhow::anyhow!("session listing failed: {e}"))?;
    let Some(session_id) = crate::principal::peer_children::find_dm_child(
        &metas,
        &principal.id,
        &target_peer,
        &host
            .principal_manager()
            .channel_port()
            .expect("conversation channel store"),
    )
    .await
    else {
        let response = ResponsePacket::Done {
            request_id,
            success: false,
            error: Some(format!(
                "no running turn on thread '{target_peer}' with peko '{name}'"
            )),
        };
        send_response(sink, response).await?;
        return Ok(());
    };

    // ── Look up the in-flight run by session id ───────────────────
    // Snapshot under the lock and drop the guard before any `.await`.
    let cancel = {
        let runs_registry = host.streaming_runs();
        let runs = runs_registry.lock().unwrap();
        runs.get(&session_id).map(|h| h.cancel.clone())
    };
    let Some(cancel) = cancel else {
        // ADR-089 D2: stopping a parked run abandons its continuation.
        // The session keeps what it has; the next message runs it anew.
        if principal.parking.unpark(&session_id).is_some() {
            let response = ResponsePacket::Done {
                request_id,
                success: true,
                error: None,
            };
            send_response(sink, response).await?;
            return Ok(());
        }
        let response = ResponsePacket::Done {
            request_id,
            success: false,
            error: Some(format!(
                "no running turn on thread '{target_peer}' with peko '{name}'"
            )),
        };
        send_response(sink, response).await?;
        return Ok(());
    };
    // A continuation that is running stops like any run, and the park
    // goes with it (`PeerChildTurns::settle`).
    cancel.cancel();

    // ── DM-channel stop marker (best-effort) ──────────────────────
    // Peer-authored via the inbound poster so the responder's
    // author-based skip rule applies — the marker never triggers an
    // agent turn. Failure is warn-only: the cancel already landed,
    // and the marker is a projection, not the stop mechanism.
    if let Some(port) = host.principal_manager().channel_port() {
        let slug = metas
            .iter()
            .find(|m| m.session_id.to_string() == session_id)
            .and_then(|m| m.slug.clone());
        if let Some(slug) = slug {
            match find_peer_dm_channel(&port, &principal.id, &format!("/{slug}")).await {
                Ok(Some(channel)) => {
                    if let Err(e) = post_peer_dm_inbound(
                        &port,
                        &principal.id,
                        &channel,
                        &target_peer.to_string(),
                        "⏹ stopped by user",
                    )
                    .await
                    {
                        warn!(
                            principal = %name,
                            "stop marker DM post failed (stop already applied): {e}"
                        );
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    warn!(
                        principal = %name,
                        "stop marker DM channel lookup failed (stop already applied): {e}"
                    );
                }
            }
        }
    }

    // ── Stop-context note for the next run ────────────────────────
    // Pushed as an ordinary steering item: the cancelled run never
    // drains it (cancel short-circuits before Gap-2), so the NEXT
    // run's first-iteration drain picks it up as context.
    let inbox = host.inbox_registry().get_or_create(&session_id).await;
    inbox.push(SteeringMessage::new(STOP_NOTE).into()).await;

    let response = ResponsePacket::Done {
        request_id,
        success: true,
        error: None,
    };
    send_response(sink, response).await?;
    Ok(())
}

/// Take what someone wrote after the stop out of the inbox.
///
/// A stopped run does not end the instant Stop is pressed: a running
/// tool returns first. A message that arrives in between finds the
/// session busy and
/// is queued for that run, which never reads it. The caller answers
/// each of these once the run has ended. The stop note and anything
/// queued before it stay for the next run to read.
async fn drain_written_after_stop(
    inboxes: &peko_session::InboxRegistry,
    session_id: &str,
) -> Vec<SteeringMessage> {
    match inboxes.peek_inbox(session_id).await {
        Some(inbox) => take_written(inbox.as_ref(), true).await.messages,
        None => Vec::new(),
    }
}

/// The client of a send, which may leave at any time. ADR-089 D7: a run
/// outlives the client that started it, and so does answering what was
/// written meanwhile. Once a packet does not go out, the rest are dropped
/// without a word.
struct MayLeave<'a> {
    client: &'a dyn ResponseSink,
    gone: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl ResponseSink for MayLeave<'_> {
    async fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
        use std::sync::atomic::Ordering;
        if !self.gone.load(Ordering::Relaxed) {
            if let Err(e) = self.client.send_bytes(bytes).await {
                tracing::info!("client left ({e}); the peko goes on without it");
                self.gone.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn max_packet(&self) -> usize {
        self.client.max_packet()
    }
}

#[cfg(test)]
mod left_in_the_inbox_tests {
    use super::*;
    use crate::daemon::cron_engine::tests::{done, Talking};

    struct Host {
        manager: Arc<PrincipalManager>,
        runs: Arc<Mutex<HashMap<String, StreamingRunHandle>>>,
        inboxes: Arc<peko_session::InboxRegistry>,
    }

    #[async_trait]
    impl PrincipalHost for Host {
        fn principal_manager(&self) -> &Arc<PrincipalManager> {
            &self.manager
        }
        fn streaming_runs(&self) -> Arc<Mutex<HashMap<String, StreamingRunHandle>>> {
            Arc::clone(&self.runs)
        }
        fn inbox_registry(&self) -> &Arc<peko_session::InboxRegistry> {
            &self.inboxes
        }
        fn config_dir(&self) -> std::path::PathBuf {
            unimplemented!()
        }
        fn path_resolver(&self) -> PathResolver {
            unimplemented!()
        }
        fn data_dir(&self) -> std::path::PathBuf {
            unimplemented!()
        }
        fn cache_dir(&self) -> std::path::PathBuf {
            unimplemented!()
        }
        async fn tunnel_dispatcher(&self) -> Option<TunnelDispatcher> {
            None
        }
        fn runtime_signing_key(&self) -> Arc<ed25519_dalek::SigningKey> {
            unimplemented!()
        }
        fn invite_revocation_set(&self) -> Arc<crate::tunnel::InviteRevocationSet> {
            unimplemented!()
        }
        fn pekohub_base_url(&self) -> String {
            unimplemented!()
        }
    }

    /// A client that leaves when it is sent a packet naming `leaves_at`
    /// (any packet for `""`), or stays.
    struct Client {
        leaves_at: Option<&'static str>,
        gone: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl ResponseSink for Client {
        async fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
            use std::sync::atomic::Ordering;
            let packet = String::from_utf8_lossy(bytes);
            if self.leaves_at.is_some_and(|at| packet.contains(at)) {
                self.gone.store(true, Ordering::SeqCst);
            }
            if self.gone.load(Ordering::SeqCst) {
                return Err(std::io::ErrorKind::NotConnected.into());
            }
            Ok(())
        }
    }

    fn send(
        t: &Talking,
        text: &'static str,
        leaves_at: Option<&'static str>,
    ) -> tokio::task::JoinHandle<()> {
        let host = Host {
            manager: Arc::clone(&t.manager),
            runs: Arc::default(),
            inboxes: t.manager.shared_inbox_registry(),
        };
        let client = Client {
            leaves_at,
            gone: false.into(),
        };
        tokio::spawn(async move {
            let _ = run_principal_send(
                1,
                &CallerContext::local(),
                "ada",
                text.into(),
                Vec::new(),
                None,
                None,
                None,
                None,
                None,
                &host,
                &client,
                PrincipalSendResponseKind::Streaming,
            )
            .await;
        })
    }

    /// "Is it cold out?" is asked, and two messages are written while its
    /// model call goes; what the conversation reads in the end.
    async fn two_more_written_meanwhile(
        t: &Talking,
        leaves_at: Option<&'static str>,
        posts: usize,
    ) -> Vec<String> {
        let release = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        t.adapter.queue_text("Nor snow.");
        let first = send(t, "Is it cold out?", leaves_at);
        t.until_asked(1).await;
        for text in ["Any rain?", "Snow?"] {
            let taken = done(t.write(text)).await;
            assert!(
                taken
                    .as_ref()
                    .is_ok_and(|r| r == crate::principal::manager::QUEUED_NOTICE),
                "{taken:?}"
            );
        }
        release.notify_one();
        done(first).await;
        t.until_posted(posts).await;
        t.posts().await
    }

    /// The client leaves (a terminal closed) at any point: while the turn
    /// runs, as its answer is sent, or as the first later answer is. What
    /// was written meanwhile is answered all the same.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_during_a_turn_whose_client_left_is_answered() {
        for leaves_at in ["", "PrincipalSentDone", "PrincipalSentSuccessor"] {
            let mut t = Talking::new().await;
            // Whom `CallerContext::local` speaks as.
            t.owner = ActorRef::User("local".into());
            t.adapter.queue_text("It is cold out.");
            assert_eq!(
                two_more_written_meanwhile(&t, Some(leaves_at), 6).await,
                [
                    "Is it cold out?",
                    "Any rain?",
                    "Snow?",
                    "It is cold out.",
                    "No, no rain.",
                    "Nor snow."
                ],
                "the client left at {leaves_at:?}"
            );
        }
    }

    /// So is one written while the message before it gets its answer.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_during_a_later_answer_is_answered() {
        let mut t = Talking::new().await;
        t.owner = ActorRef::User("local".into());
        t.adapter.queue_error("HTTP error 401: invalid api key");
        let failed = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        let answered = t.adapter.hold_last();
        t.adapter.queue_text("Nor snow.");
        let first = send(&t, "Is it cold out?", None);
        t.until_asked(1).await;
        done(t.write("Any rain?")).await.unwrap();
        failed.notify_one();
        t.until_asked(2).await;
        done(t.write("Snow?")).await.unwrap();
        answered.notify_one();
        done(first).await;
        t.until_posted(5).await;
        assert_eq!(
            t.posts().await,
            [
                "Is it cold out?",
                "Any rain?",
                "Snow?",
                "No, no rain.",
                "Nor snow."
            ]
        );
    }

    /// A new message may start its turn before a queued one gets its own:
    /// the queued one goes back to the inbox, for that turn.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_queued_message_another_turn_got_ahead_of_is_kept() {
        let t = Talking::new().await;
        let ingress = t
            .manager
            .ensure_peer_child_ingress(&t.principal, &t.owner)
            .await
            .unwrap();
        let host = Host {
            manager: Arc::clone(&t.manager),
            runs: Arc::default(),
            inboxes: t.manager.shared_inbox_registry(),
        };
        let client = Client {
            leaves_at: None,
            gone: false.into(),
        };
        let turns = t.manager.peer_child_turns_for(&t.principal).await.unwrap();
        let session = ingress.child_id;
        let _ahead = host.inboxes.try_acquire_run(&session).await.unwrap();
        run_steering_successor(
            &host,
            &client,
            1,
            &t.principal,
            turns,
            &session,
            t.owner.clone(),
            t.owner.clone(),
            SteeringMessage::from_peer("Any rain?"),
            None,
            t.manager.channel_port(),
            ingress.dm_channel,
        )
        .await
        .unwrap();
        let inbox = host.inboxes.peek_inbox(&session).await.unwrap();
        assert_eq!(inbox.peer_messages_waiting().await, 1);
    }

    /// A turn that fails leaves what was written meanwhile to be answered.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_during_a_turn_that_fails_is_answered() {
        for leaves_at in [None, Some("")] {
            let mut t = Talking::new().await;
            // Whom `CallerContext::local` speaks as.
            t.owner = ActorRef::User("local".into());
            t.adapter.queue_error("HTTP error 401: invalid api key");
            assert_eq!(
                two_more_written_meanwhile(&t, leaves_at, 5).await,
                [
                    "Is it cold out?",
                    "Any rain?",
                    "Snow?",
                    "No, no rain.",
                    "Nor snow."
                ],
                "the client left at {leaves_at:?}"
            );
        }
    }
}

#[cfg(test)]
mod after_stop_tests {
    use super::*;

    async fn queued(inboxes: &peko_session::InboxRegistry, session: &str) -> Vec<String> {
        let inbox = inboxes.peek_inbox(session).await.expect("inbox");
        let left = inbox.drain_steering().await;
        left.into_iter().map(|m| m.content).collect()
    }

    #[tokio::test]
    async fn what_was_written_after_the_stop_is_taken_and_the_rest_stays() {
        let inboxes = peko_session::InboxRegistry::new(
            crate::async_exec::executor::executor::default_inbox_factory(),
        );
        let inbox = inboxes.get_or_create("s").await;
        inbox
            .push(SteeringMessage::from_peer("before").into())
            .await;
        inbox.push(SteeringMessage::new(STOP_NOTE).into()).await;
        inbox.push(SteeringMessage::from_peer("after").into()).await;
        inbox.push(SteeringMessage::new("a note").into()).await;

        let written = drain_written_after_stop(&inboxes, "s").await;

        assert_eq!(
            written
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["after"]
        );
        assert!(written[0].from_peer);
        assert_eq!(queued(&inboxes, "s").await, ["before", STOP_NOTE, "a note"]);
    }

    #[tokio::test]
    async fn without_a_stop_note_nothing_is_taken() {
        let inboxes = peko_session::InboxRegistry::new(
            crate::async_exec::executor::executor::default_inbox_factory(),
        );
        let inbox = inboxes.get_or_create("s").await;
        inbox
            .push(SteeringMessage::from_peer("waiting").into())
            .await;

        assert!(drain_written_after_stop(&inboxes, "s").await.is_empty());
        assert_eq!(queued(&inboxes, "s").await, ["waiting"]);
        assert!(drain_written_after_stop(&inboxes, "none").await.is_empty());
    }
}

/// Refuse a send before anything is posted: an `Error` packet, then a
/// failed `Done`.
/// Longest visitor id a local caller may vouch for.
const VISITOR_ID_MAX: usize = 128;

/// The visitor `send_as` names, as a local actor (ADR-113 D7).
///
/// `actor` is `visitor:<id>` or `visitor:local:<id>`; the id is what the
/// bridge knows the person by (a phone number, an email address, a
/// ticket). A Hub visitor is not accepted: PekoHub mints those.
fn parse_vouched_visitor(actor: &str) -> Result<peko_auth::ActorRef, String> {
    let id = actor
        .strip_prefix("visitor:")
        .map(|rest| rest.strip_prefix("local:").unwrap_or(rest))
        .ok_or_else(|| {
            format!("`{actor}` is not a visitor: send as `visitor:<id>`, for example `visitor:+15550100`")
        })?;
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._+@-".contains(c);
    if id.is_empty() || id.len() > VISITOR_ID_MAX || !id.chars().all(allowed) {
        return Err(format!(
            "`{id}` is not a usable visitor id: use 1 to {VISITOR_ID_MAX} letters, digits, or `. _ + @ -`"
        ));
    }
    Ok(peko_auth::ActorRef::Visitor(peko_subject::Route::local(id)))
}

/// The text of the seed file at `path`, for `peko create --seed` with a
/// seed too large for one request. Only an operator caller (the owner's
/// own command line on this computer) may have the daemon read a file.
async fn read_seed_file(caller: &CallerContext, path: &str) -> Result<String, String> {
    if !caller.is_operator() {
        return Err("only a command on this computer may name a seed file".into());
    }
    let path = std::path::Path::new(path);
    if !path.is_absolute() {
        return Err(format!(
            "the seed path must be absolute: {}",
            path.display()
        ));
    }
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if meta.len() > crate::principal::seed::SEED_TEXT_MAX_BYTES as u64 {
        return Err(format!(
            "{} is larger than a seed may be ({} MB)",
            path.display(),
            crate::principal::seed::SEED_TEXT_MAX_BYTES / (1024 * 1024)
        ));
    }
    tokio::fs::read_to_string(path)
        .await
        .map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Why `trusted` is refused (ADR-113 D1).
const TRUSTED_RETIRED: &str = "`trusted` is retired: give them their own section in the peko's \
     ACCESS.toml instead (Sharing, in the peko's profile in Peko Chat), listing what they may reach";

/// Admit `send_as` (ADR-113 D7): only a caller with the owner's settings
/// authority, on this host, may say a message is from a visitor. The
/// runtime records who vouched; it does not verify the visitor.
async fn vouch_for_visitor(
    caller: &CallerContext,
    principal: &Principal,
    host: &dyn PrincipalHost,
    send_as: &crate::ipc::packet::SendAs,
) -> Result<peko_auth::ActorRef, String> {
    let refusal = "only this peko's owner, from this computer, may send a message as a visitor";
    // ADR-146 D10: the website door sends for a PekoHub account whose
    // door token it checked. No one else names an account here.
    if send_as.actor.starts_with("user:") {
        return vouched_hub_person(caller, principal, host, send_as).await;
    }
    let visitor = parse_vouched_visitor(&send_as.actor)?;
    // The website door's visitors are its own (`web.<random>`, issued in
    // a signed token): no one else sends as one of them.
    if !caller.is_terminal()
        && crate::principal::web_visitors::is_web_visitor(&visitor.canonical_address())
    {
        return Err(format!(
            "`{}` is a visitor of the peko's website door; send as an id of your own",
            send_as.actor
        ));
    }
    // A `relay` key exists to vouch for visitors, and does nothing else.
    if caller.is_relay_key() {
        return Ok(register_vouched(caller, principal, host, send_as, visitor).await);
    }
    if !caller.is_operator() {
        return Err(refusal.into());
    }
    {
        let config = principal.config.read().await;
        let resource = principal_resource(&*config);
        check_permission(
            &resource,
            Permission::ManageSettings,
            &caller.permission_subject(resource.owner()),
            &*host_keys(host),
        )
        .map_err(|_| refusal.to_string())?;
    }
    Ok(register_vouched(caller, principal, host, send_as, visitor).await)
}

/// The PekoHub account the website door sends for (ADR-146 D10): the one
/// it holds a checked door token for, and no other.
async fn vouched_hub_person(
    caller: &CallerContext,
    principal: &Principal,
    host: &dyn PrincipalHost,
    send_as: &crate::ipc::packet::SendAs,
) -> Result<peko_auth::ActorRef, String> {
    let checked = crate::principal::web_visitors::HUB_PERSON
        .try_with(Clone::clone)
        .ok()
        .flatten();
    let account = send_as.actor.strip_prefix("user:hub:").unwrap_or_default();
    if !caller.is_terminal()
        || checked.as_deref() != Some(send_as.actor.as_str())
        || !crate::principal::web_visitors::is_account_id(account)
    {
        return Err(format!(
            "`{}` is a person's own address: only they send as themselves. Send as \
             `visitor:<id>`",
            send_as.actor
        ));
    }
    let person = peko_auth::ActorRef::User(peko_subject::Route::hub(account));
    let name = send_as
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let Some(port) = host.principal_manager().channel_port() {
        port.register_actor(
            &person,
            Some(account),
            None,
            None,
            name,
            peko_channel::Registration::Registered,
        )
        .await
        .map_err(|e| format!("could not record who is writing: {e}"))?;
    }
    if let Some(audit) = host.observability() {
        let _ = audit
            .audit_security_with_caller(
                Some(&caller.subject()),
                "principal.hub_person_at_door",
                Some(&principal.id.0),
                serde_json::json!({ "person": person.canonical_address() }),
            )
            .await;
    }
    Ok(person)
}

/// Record that `caller` vouched for `visitor`: their name, if given, and
/// the audit entry. The runtime does not check who the visitor is.
async fn register_vouched(
    caller: &CallerContext,
    principal: &Principal,
    host: &dyn PrincipalHost,
    send_as: &crate::ipc::packet::SendAs,
    visitor: peko_auth::ActorRef,
) -> peko_auth::ActorRef {
    let name = send_as
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let (Some(name), Some(port)) = (name, host.principal_manager().channel_port()) {
        let _ = port
            .register_actor(
                &visitor,
                None,
                None,
                None,
                Some(name),
                peko_channel::Registration::LocalOnly,
            )
            .await;
    }
    if let Some(audit) = host.observability() {
        let _ = audit
            .audit_security_with_caller(
                Some(&caller.subject()),
                "principal.visitor_vouched",
                Some(&principal.id.0),
                serde_json::json!({
                    "visitor": visitor.canonical_address(),
                    "name": name,
                    "key_id": caller.api_key_id(),
                }),
            )
            .await;
    }
    visitor
}

async fn refuse_send(
    sink: &dyn ResponseSink,
    request_id: u64,
    reason: String,
) -> anyhow::Result<()> {
    send_response(
        sink,
        ResponsePacket::Error {
            request_id,
            message: reason.clone(),
        },
    )
    .await?;
    send_response(
        sink,
        ResponsePacket::Done {
            request_id,
            success: false,
            error: Some(reason),
        },
    )
    .await
}

/// Shared body for `RequestPacket::PrincipalSend` and
/// `RequestPacket::PrincipalSendStream`. Both IPC variants run the
/// peer's standing child turn via the streaming machinery
/// (`PeerChildTurns::drive_turn_streaming` — Phase 7) and register a
/// `CancellationToken` in `streaming_runs`, so the
/// `PrincipalStop` IPC works uniformly regardless of which
/// variant the caller chose. The only difference at the wire level is
/// the success packet — `PrincipalSent` for `OneShot` and
/// `PrincipalSentDone` for `Streaming` — selected by `response_kind`.
///
/// ADR-057: the peer (attribution identity) and the permission
/// authority both derive from the `CallerContext` — the wire carries
/// no user identity. `peer = caller.attribution_subject()` (the
/// conversation key: hub user when the runtime is logged into
/// pekohub, else `user:local`; the JWT sub for bridge callers; the
/// typed apikey actor for API-key callers) and
/// `authority = caller.subject()` (the grant-matching projection).
#[allow(clippy::too_many_arguments)]
async fn run_principal_send(
    request_id: u64,
    caller: &CallerContext,
    name: &str,
    message: String,
    attachment_paths: Vec<String>,
    answers: Option<peko_protocol::channel::Answers>,
    reply_to: Option<String>,
    about: Option<crate::ipc::packet::About>,
    override_model: Option<String>,
    send_as: Option<crate::ipc::packet::SendAs>,
    host: &dyn PrincipalHost,
    sink: &dyn ResponseSink,
    response_kind: PrincipalSendResponseKind,
) -> anyhow::Result<()> {
    let name = name.to_string();
    // Look up the principal first — short-circuit with a clean Error
    // packet and Done so the client doesn't hang waiting on a
    // never-arriving response.
    let principal = match load_principal(host, &name).await {
        Some(p) => p,
        None => {
            let response = ResponsePacket::Error {
                request_id,
                message: format!("Peko '{}' not found", name),
            };
            send_response(sink, response).await?;
            let done = ResponsePacket::Done {
                request_id,
                success: false,
                error: Some(format!("Peko '{name}' not found")),
            };
            send_response(sink, done).await?;
            return Ok(());
        }
    };

    // ADR-088 D1: the engine reads attached files itself, so only the
    // local operator, on this host, may name them. A relay key attaches
    // only what it uploaded (`upload:<id>`), never a path.
    let relayed_uploads = caller.is_relay_key()
        && attachment_paths
            .iter()
            .all(|a| a.starts_with(crate::ipc::uploads::PREFIX));
    if !attachment_paths.is_empty() && !caller.is_local() && !relayed_uploads {
        return refuse_send(
            sink,
            request_id,
            "attachments can only be sent by the local user".to_string(),
        )
        .await;
    }
    // ADR-121 D5: `upload:<id>` names a file a service sent in over the
    // HTTP door; it is removed once the send has copied it.
    let uploads_dir = crate::ipc::uploads::default_dir();
    let (attachment_paths, used_uploads) =
        match crate::ipc::uploads::resolve(&uploads_dir, &attachment_paths) {
            Ok(resolved) => resolved,
            Err(reason) => return refuse_send(sink, request_id, reason).await,
        };

    // ADR-113 D7: a caller with the owner's authority may send for a
    // visitor it vouches for; the run is then that visitor's.
    let peer = match &send_as {
        Some(send_as) => match vouch_for_visitor(caller, &principal, host, send_as).await {
            Ok(visitor) => visitor,
            Err(reason) => return refuse_send(sink, request_id, reason).await,
        },
        // An API key attributes as the owner: only an `owner` or `admin`
        // key may speak as them. Any other key names the visitor.
        None if !caller.may_send_as_itself() => {
            return refuse_send(
                sink,
                request_id,
                "this key may not speak as the peko's owner: send as the visitor \
                 whose message this is (send_as: {\"actor\": \"visitor:<id>\"}), or use \
                 an owner key"
                    .to_string(),
            )
            .await;
        }
        None => caller.attribution_subject(),
    };
    let channel = ChannelContext {
        kind: ChannelKind::Cli,
        // The channel flag is informational — both variants are
        // routed through the streaming machinery and the streaming_runs
        // registry now, so a `OneShot` request still has cancel
        // capability.
        streaming: matches!(response_kind, PrincipalSendResponseKind::Streaming),
    };

    // Permission check (+ session recall parity) via the shared
    // builder — audit H1: both the IPC streaming path and
    // `PrincipalManager::receive*` funnel through
    // `PrincipalManager::build_router_context`, so permission checks
    // and per-message configuration can't drift between variants. The
    // assembled context is otherwise unused: Phase 7 drives the turn
    // in the peer's standing child (below), not through the router.
    let permission_subject = caller.permission_subject(&principal.config.read().await.owner);
    if let Err(e) = host
        .principal_manager()
        .build_router_context_as(
            &principal,
            peer.clone(),
            permission_subject.clone(),
            message.clone(),
            channel,
            override_model.clone(),
        )
        .await
    {
        let response = ResponsePacket::Error {
            request_id,
            message: format!("Failed to build router context: {e}"),
        };
        send_response(sink, response).await?;
        let done = ResponsePacket::Done {
            request_id,
            success: false,
            error: Some(e.to_string()),
        };
        send_response(sink, done).await?;
        return Ok(());
    }

    let stamps =
        crate::principal::trust::stamps_for(&principal, host.principal_manager().channel_port());
    // ADR-081 D4: the operator is admitted to chat (above), but chats at
    // the trust of whom it is — the local user.
    // The owner sees tool inputs/outputs and thinking on the stream;
    // anyone else sees tool names and status only.
    let owner_view = stamps.driver(&peer, &peer).await.trust == peko_tools_core::Trust::Owner;

    // Phase 7: the turn runs in the peer's standing child of the
    // trunk (provisioned on first contact). The child session id keys
    // the run permit, the steering inbox, and the streaming run's
    // drain — `root:{peer}` sessions are retired.
    //
    // Phase 11: `ensure_child_ingress` also returns the peer's DM
    // channel; the inbound message is posted there (attributed to the
    // peer's ActorRef wire form) before the permit is acquired, so the
    // conversation's durable home is written exactly once regardless
    // of which branch (drive / queue) runs below. A post failure
    // rejects the ingress with the same error shape the pre-Phase-11
    // chat-log write used.
    //
    // B8c.4: the full ingress sequence (resolve child + DM channel,
    // post inbound, acquire or queue) is unified in
    // `drive_principal_ingress`. The IPC ingress differs from
    // `receive_streaming` only in how it formats the outcome — same
    // wire-format prefixes preserved below.
    // ADR-155 D3: the owner points their own peko at a message in another
    // conversation they are in. The turn is shown that message as this
    // computer holds it; anything else is refused before a word is posted.
    let about_note = match &about {
        None => None,
        Some(_) if send_as.is_some() || !caller.is_local() || !owner_view => {
            return refuse_send(
                sink,
                request_id,
                "only a peko's owner, on this computer, can point it at a message in another \
                 conversation"
                    .to_string(),
            )
            .await;
        }
        Some(about) => {
            let Some(port) = host.principal_manager().channel_port() else {
                return refuse_send(
                    sink,
                    request_id,
                    "conversations are unavailable on this computer".to_string(),
                )
                .await;
            };
            match crate::principal::owner_conversations::about_note(
                port.as_ref(),
                &principal.id.0,
                &about.channel_id,
                about.msg_id.as_deref().filter(|id| !id.trim().is_empty()),
            )
            .await
            {
                Ok(note) => Some(crate::principal::manager::AboutIngress {
                    about: crate::ipc::packet::About {
                        channel_id: about.channel_id.clone(),
                        msg_id: about.msg_id.clone().filter(|id| !id.trim().is_empty()),
                    },
                    note,
                }),
                Err(reason) => return refuse_send(sink, request_id, reason).await,
            }
        }
    };
    // ADR-114 D1: answers travel with their readable text, which is
    // what the peko's turn reads.
    if answers.is_some() && message.trim().is_empty() {
        return refuse_send(
            sink,
            request_id,
            "answers need their readable text as the message".to_string(),
        )
        .await;
    }
    // ADR-088 D2: copy attachments into the workspace before anything
    // is posted; a refused file refuses the whole message.
    let attachments = if attachment_paths.is_empty() {
        Vec::new()
    } else {
        let dir = host
            .principal_manager()
            .attachments_dir(&principal, &peer, None)
            .await;
        match crate::principal::attachments::ingest_into(
            &principal.workspace_path,
            &dir,
            &attachment_paths,
        )
        .await
        {
            Ok(attachments) => {
                crate::ipc::uploads::remove(&uploads_dir, &used_uploads);
                attachments
            }
            Err(reason) => return refuse_send(sink, request_id, reason).await,
        }
    };
    let ingress_outcome = host
        .principal_manager()
        .drive_principal_ingress(
            &principal,
            &peer,
            &message,
            &attachments,
            answers.as_ref(),
            reply_to.as_deref(),
            about_note.as_ref(),
            IngressMode::Interactive,
        )
        .await;
    // A scheduled send learns here that its message is in the
    // conversation: posted, then run, queued or saved for a parked run.
    if matches!(
        ingress_outcome,
        Ok(IngressOutcome::Ready { .. }
            | IngressOutcome::Queued { .. }
            | IngressOutcome::Parked { .. })
    ) {
        let _ = crate::ipc::handlers::SEND_ACCEPTED
            .try_with(|accepted| accepted.store(true, std::sync::atomic::Ordering::Relaxed));
    }
    // The `permit` inside the Ready variant is the per-session run
    // permit that gates concurrent `principal_send*` calls — it MUST
    // stay alive for the lifetime of the streaming task that runs
    // after this match. Bind it before the match so the binding
    // outlives the early-return branches (Queued/Err).
    let (session_id, dm_channel, _permit_guard, hook_note): (
        String,
        Option<peko_channel::ChannelId>,
        Option<peko_session::RunPermitGuard>,
        crate::principal::turn_hooks::Verdict,
    ) = match ingress_outcome {
        Ok(IngressOutcome::Ready {
            child_id,
            dm_channel,
            permit,
            hook_note,
        }) => (child_id, dm_channel, Some(permit), hook_note),
        Ok(IngressOutcome::Queued { child_id }) => {
            // Phase 11: the "Queued…" notice is transport UX — no DM
            // channel row; the inbound post above is the durable
            // record.
            //
            // The streaming variant (the CLI's path) signals the busy
            // path distinguishably: no content packet, just
            // `Done { success: false }` with a `[queued]`-prefixed
            // error (mirrors the `[not_found]` convention on
            // `PrincipalLog` errors). The CLI prints a busy notice and
            // exits 0, or enters its `--wait` loop. The one-shot
            // variant (peko-desktop) keeps the legacy
            // `PrincipalSent { content }` shape unchanged.
            match response_kind {
                PrincipalSendResponseKind::Streaming => {
                    let done = ResponsePacket::Done {
                        request_id,
                        success: false,
                        error: Some(format!(
                            "[queued] peko '{name}' is busy — message queued for session {child_id}"
                        )),
                    };
                    send_response(sink, done).await?;
                }
                PrincipalSendResponseKind::OneShot => {
                    let queued = crate::principal::manager::QUEUED_NOTICE.to_string();
                    let final_packet = ResponsePacket::PrincipalSent {
                        request_id,
                        content: queued,
                    };
                    send_response(sink, final_packet).await?;
                    let done = ResponsePacket::Done {
                        request_id,
                        success: true,
                        error: None,
                    };
                    send_response(sink, done).await?;
                }
            }
            return Ok(());
        }
        Ok(IngressOutcome::Held) => {
            // ADR-143 D6: the owner's hook held it. A bridge reads the
            // `[held]` prefix and sends the person nothing.
            match response_kind {
                PrincipalSendResponseKind::Streaming => {
                    let done = ResponsePacket::Done {
                        request_id,
                        success: false,
                        error: Some(
                            "[held] the owner's check held this message; the peko did not \
                             read it"
                                .to_string(),
                        ),
                    };
                    send_response(sink, done).await?;
                }
                PrincipalSendResponseKind::OneShot => {
                    let done = ResponsePacket::Done {
                        request_id,
                        success: true,
                        error: None,
                    };
                    send_response(sink, done).await?;
                }
            }
            return Ok(());
        }
        Ok(IngressOutcome::Stopped { notice }) => {
            // ADR-133 D3: the peko stopped this visitor. A bridge reads the
            // `[blocked]` prefix and stops relaying (or says so itself).
            let notice = notice.unwrap_or_else(|| "This conversation is paused.".to_string());
            match response_kind {
                PrincipalSendResponseKind::Streaming => {
                    let done = ResponsePacket::Done {
                        request_id,
                        success: false,
                        error: Some(format!("[blocked] {notice}")),
                    };
                    send_response(sink, done).await?;
                }
                PrincipalSendResponseKind::OneShot => {
                    let final_packet = ResponsePacket::PrincipalSent {
                        request_id,
                        content: notice,
                    };
                    send_response(sink, final_packet).await?;
                    let done = ResponsePacket::Done {
                        request_id,
                        success: true,
                        error: None,
                    };
                    send_response(sink, done).await?;
                }
            }
            return Ok(());
        }
        Ok(IngressOutcome::Parked { parked, .. }) => {
            // ADR-089 D2: the session waits on a disruption; the message
            // is saved and answered when the run continues. Transport
            // UX, like `Queued` — the CLI treats the `[queued]` prefix
            // as "not answered yet".
            let notice = crate::principal::parking::waiting_notice(&name, &parked);
            match response_kind {
                PrincipalSendResponseKind::Streaming => {
                    let done = ResponsePacket::Done {
                        request_id,
                        success: false,
                        error: Some(format!("[queued] {notice}")),
                    };
                    send_response(sink, done).await?;
                }
                PrincipalSendResponseKind::OneShot => {
                    let final_packet = ResponsePacket::PrincipalSent {
                        request_id,
                        content: notice,
                    };
                    send_response(sink, final_packet).await?;
                    let done = ResponsePacket::Done {
                        request_id,
                        success: true,
                        error: None,
                    };
                    send_response(sink, done).await?;
                }
            }
            return Ok(());
        }
        Err(e) => {
            let msg = match &e {
                IngressError::Resolve(_) => "Failed to resolve peer child ingress",
                IngressError::Post(_) => "Failed to persist chat input",
            };
            let err_str = format!("{e}");
            let response = ResponsePacket::Error {
                request_id,
                message: format!("{msg}: {err_str}"),
            };
            send_response(sink, response).await?;
            let done = ResponsePacket::Done {
                request_id,
                success: false,
                error: Some(err_str),
            };
            send_response(sink, done).await?;
            return Ok(());
        }
    };
    // Local alias for the post-dm-reply call sites below. The
    // helper post-dm-inbound internally; the post-dm-reply path is
    // caller-driven (the streaming task owns the response text).
    let channel_port = host.principal_manager().channel_port();

    // silence unused-bindings warning when the early-return arms above
    // are the only path taken in tests (none — kept for robustness)
    let _permit_guard = _permit_guard;

    // Bounded channel for streaming events. Capacity 256; a slow client
    // back-pressures the root agent (events are dropped on `try_send`
    // failure). Note: for the `OneShot` variant we still drain the
    // channel into a temporary buffer — the `Streaming` branch emits
    // the chunks, the `OneShot` branch discards them because the
    // client expects a single `PrincipalSent { content }` at the end.
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel::<AgenticEvent>(256);

    // Oneshot for the final turn outcome. Phase 7: the task drives a
    // peer-child turn (`PeerChildTurns::drive_turn_streaming`), whose
    // `StreamingResumeOutcome.final_text` is the authoritative answer
    // the success packet carries.
    //
    // B8c.4: re-fetch `turns` from the principal manager. The helper
    // already built the cached instance internally; this is a single
    // `HashMap` lookup, not a re-construction.
    let turns = host
        .principal_manager()
        .peer_child_turns_for(&principal)
        .await
        .map_err(|e| {
            anyhow::anyhow!("failed to build peer-child turn driver after ingress: {e}")
        })?;
    let (result_tx, result_rx) =
        tokio::sync::oneshot::channel::<anyhow::Result<StreamingResumeOutcome>>();

    let on_event = move |event: AgenticEvent| {
        let _ = event_tx.try_send(event);
    };

    // Stop plumbing. The cancel token is shared between the spawned
    // agentic loop (it ends a wait for the model, and is checked at
    // iteration boundaries) and the
    // in-flight run registry (the `PrincipalStop` IPC handler flips
    // it). The registry is keyed by the peer child session id; the
    // per-session run permit guarantees at most one run per key. The
    // Drop guard removes the registry entry on every return path,
    // including the early sink-error return below and panics.
    let cancel = tokio_util::sync::CancellationToken::new();
    let interrupt_acked = Arc::new(tokio::sync::Notify::new());
    let run_handle = StreamingRunHandle {
        principal_name: name.clone(),
        cancel: cancel.clone(),
        interrupt_acked: Arc::clone(&interrupt_acked),
    };
    {
        let runs_registry = host.streaming_runs();
        let mut runs = runs_registry.lock().unwrap();
        runs.insert(session_id.clone(), run_handle);
    }
    let _run_guard = StreamingRunGuard {
        registry: host.streaming_runs(),
        session_id: session_id.clone(),
    };

    // Run the peer-child turn in a background task. When the task
    // completes, the event_tx is dropped, closing the channel and
    // signalling the handler to flush. The `_permit_guard` is moved
    // into the spawn scope so its `Drop` runs only when the agentic
    // loop completes — releasing the per-session run permit back to
    // the registry.
    let permit_for_task = _permit_guard;
    let turns_for_task = Arc::clone(&turns);
    let session_id_for_task = session_id.clone();
    // ADR-088 D4: the turn reads the message plus a note per file;
    // images, audio, and video go along for a model that takes them.
    // ADR-126 D5, D6: the turn reads the post's id, and for a reply the
    // start of the message it answers.
    let message = match (host.principal_manager().channel_port(), &dm_channel) {
        (Some(port), Some(dm)) => {
            let id = crate::principal::peer_dm::posted_id(port.as_ref(), dm, &message).await;
            crate::principal::peer_dm::dm_turn_text(
                port.as_ref(),
                dm,
                id.as_deref(),
                reply_to.as_deref(),
                &message,
            )
            .await
        }
        _ => message,
    };
    // ADR-143 D6: the owner's `Incoming` hooks' note rides beside it.
    let message = hook_note.noted(&message);
    // ADR-155 D3: so does the message the owner pointed at.
    let message = match &about_note {
        Some(about) => format!("{message}\n\n{}", about.note),
        None => message,
    };
    let message_for_task =
        crate::principal::attachments::turn_text(&message, &principal.workspace_path, &attachments);
    let media_for_task =
        crate::principal::attachments::media(&principal.workspace_path, &attachments);
    let override_model_for_task = override_model.clone();
    // ADR-078: the run acts for the peer who spoke, at the trust their
    // permission subject earns.
    let driver = turns.driver(&peer, &peer).await;
    let acting_for = turns
        .root_stamp(
            Some(&driver),
            &session_id,
            peko_tools_core::Origin::Ingress { channel: None },
        )
        .await;
    // A turn for someone other than the owner runs as a conversation turn,
    // as one that arrives over a channel does: it is the same conversation,
    // and the same care applies (a person left with no reply is asked
    // about once; a closing remark that says nothing is not posted).
    let conversation_for_task = (!acting_for.is_owner())
        .then(|| channel_port.clone().zip(dm_channel.clone()))
        .flatten();
    let child_turn_handle = tokio::spawn(async move {
        let _permit_held = permit_for_task;
        let result = match &conversation_for_task {
            Some((port, channel)) => {
                turns_for_task
                    .drive_conversation_turn(
                        Some((port, channel)),
                        &session_id_for_task,
                        &message_for_task,
                        media_for_task,
                        Arc::new(on_event),
                        Some(cancel),
                        override_model_for_task,
                        acting_for,
                    )
                    .await
            }
            None => {
                turns_for_task
                    .drive_turn_streaming_with_media(
                        &session_id_for_task,
                        &message_for_task,
                        media_for_task,
                        Arc::new(on_event),
                        Some(cancel),
                        override_model_for_task,
                        acting_for,
                    )
                    .await
            }
        };
        let _ = result_tx.send(result);
    });

    // Drain the channel. For `Streaming` we forward each delta to the
    // client; for `OneShot` we discard the events and rely on the final
    // `PrincipalSent { content }` to carry the answer. Either way, a
    // sink-write error aborts the root agent task and returns early.
    //
    // We also forward a content-free `PrincipalSentIteration` marker on
    // every observed `Lifecycle{Running}` event so the desktop frontend
    // can break chat bubbles at agentic-iteration boundaries (text
    // emitted before a tool call and text emitted after it come from
    // different LLM turns). Tool-call / thinking / retry / usage events
    // stay backend-only and are dropped — the bubble break is driven
    // solely by the iteration counter, not by re-emitting those events.
    //
    // For thin consumers that don't persist the session JSONL we
    // still *accumulate* the run summary
    // — `ToolStart` / `ToolEnd` / `Usage` events are correlated into
    // `iteration`, `tool_errors`, and `usage` and emitted as a single
    // `RunSummary` packet right before the final `Done`. ADR-042 keeps
    // these events off the per-event wire (no streaming deltas), but
    // the summary path is opt-in for end-of-run.
    let mut iteration: u32 = 0;
    // Tool-name cache so `ToolEnd { success: false }` records can show
    // `<tool_name>` instead of a bare `tool_id`. Populated by
    // `ToolStart`, consulted by `ToolEnd`. The map is bounded by the
    // LLM's parallel-tool-call fanout in any one iteration (≤ ~10),
    // so memory cost is negligible.
    let mut steps = StreamSteps::new(
        owner_view,
        Arc::clone(host.principal_manager().tooling().dispatcher().redactor()),
    );
    // Cumulative token usage. `peko-engine` emits exactly one
    // `AgenticEvent::Usage` per run, immediately before
    // `Lifecycle{End}` — so capturing the last seen is sufficient.
    let mut usage: Option<RunUsageSummary> = None;
    // Last `Lifecycle{Error}` observed on the event stream. The
    // engine emits one right before returning `Err` (LLM transport
    // failure after retry exhaustion, quota trips, ...); the
    // completion branch below uses it to rescue failures that an
    // upstream producer swallowed into an `Ok` outcome with empty
    // final text (which the CLI would render as an empty reply with
    // exit 0 — silent failure).
    let mut run_error: Option<String> = None;
    // Heartbeat ticker. The CLI applies a per-packet idle timeout
    // (`CLI_TIMEOUT_SECS`, 60s) to this stream, and long tool calls emit
    // no events — so a >60s `Bash`/`curl`/compile would otherwise kill a
    // healthy run with "Stream closed unexpectedly" (2026-08-07 field
    // test, Finding 3). Ticking a `Heartbeat` packet every
    // `HEARTBEAT_INTERVAL_SECS` keeps both the CLI's stream timeout and
    // the socket-level `recv_timeout` from firing. The packet variant
    // predates this emitter; CLIs already ignore it, and unknown-variant
    // fallthroughs keep old clients wire-compatible.
    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // ADR-089 D7: a run outlives the client that started it. When the
    // client goes away, nothing more is sent to it, and the turn runs on:
    // its reply lands in the DM channel like any reply.
    let mut client_gone = false;
    loop {
        let event = tokio::select! {
            ev = event_rx.recv() => match ev {
                Some(e) => e,
                None => break,
            },
            _ = heartbeat.tick(), if !client_gone => {
                let beat = ResponsePacket::Heartbeat { request_id };
                if let Err(e) = send_response(sink, beat).await {
                    tracing::info!("client left mid-run ({e}); the run continues");
                    client_gone = true;
                }
                continue;
            }
        };
        // (packet, debug label) — the label is captured up front so the
        // error log below can refer to it after `packet` has been moved
        // into `send_response`.
        let (packet, packet_label) = match event {
            AgenticEvent::Lifecycle {
                phase: peko_engine::LifecyclePhase::Running,
                ..
            } => {
                iteration += 1;
                steps.new_iteration();
                (
                    ResponsePacket::PrincipalSentIteration {
                        request_id,
                        iteration,
                    },
                    "PrincipalSentIteration",
                )
            }
            event @ (AgenticEvent::ToolStart { .. }
            | AgenticEvent::ToolEnd { .. }
            | AgenticEvent::Thinking { .. }) => match steps.packet(request_id, event) {
                Some(step) => step,
                None => continue,
            },
            AgenticEvent::AssistantDelta { text, .. }
            | AgenticEvent::AssistantText { text, .. } => (
                ResponsePacket::PrincipalSentChunk {
                    request_id,
                    delta: text,
                },
                "PrincipalSentChunk",
            ),
            // Backend-only events: no packet, just mutate accumulators
            // and continue to the next iteration of the channel-drain
            // loop. The single `RunSummary` packet is emitted after the
            // channel closes (see below).
            AgenticEvent::Usage {
                prompt_tokens,
                completion_tokens,
                total_tokens,
                ..
            } => {
                usage = Some(RunUsageSummary {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                });
                continue;
            }
            // `Lifecycle{Error}` is emitted by the engine immediately
            // before it returns `Err` (e.g. "connection closed before
            // message completed" after the retry budget runs out).
            // Capture it; the event itself stays backend-only.
            AgenticEvent::Lifecycle {
                phase: peko_engine::LifecyclePhase::Error,
                error,
                ..
            } => {
                if let Some(msg) = error {
                    run_error = Some(msg);
                }
                continue;
            }
            _ => continue, // retry / tool-call previews / status stay backend-only
        };
        if matches!(response_kind, PrincipalSendResponseKind::Streaming) && !client_gone {
            if let Err(e) = send_response(sink, packet).await {
                tracing::info!(
                    "client left mid-run (sending {packet_label}: {e}); the run continues"
                );
                client_gone = true;
            }
        }
        // For OneShot we drop the chunk/iteration packet — the client
        // expects one final packet with the full answer, not deltas.
    }

    // The channel closed because the child-turn task dropped
    // `event_tx`. Await the result.
    let turn_result = match result_rx.await {
        Ok(r) => r,
        Err(_) => Err(anyhow::anyhow!(
            "peer-child turn task died before producing a result"
        )),
    };
    let _ = child_turn_handle.await;

    // From here on a client that left is no reason to stop: the reply goes
    // to the DM channel, and what was written meanwhile is answered.
    let client = MayLeave {
        client: sink,
        gone: client_gone.into(),
    };
    let sink: &dyn ResponseSink = &client;

    // Rescue swallowed failures: when the engine signalled
    // `Lifecycle{Error}` but the turn outcome still came back `Ok`
    // with empty final text, the real `Err` was lost upstream.
    // Convert to the failure path below so the client receives an
    // Error packet + `Done { success: false }` (non-zero CLI exit)
    // and the failure is recorded beside the conversation (ADR-089 D5).
    let turn_result = match turn_result {
        Ok(outcome) if outcome.final_text.trim().is_empty() && run_error.is_some() => {
            Err(anyhow::anyhow!(run_error.unwrap()))
        }
        other => other,
    };

    // A turn stopped just after its answer was complete still has one.
    let user_stopped = {
        let runs_registry = host.streaming_runs();
        let runs = runs_registry.lock().unwrap();
        runs.get(&session_id)
            .is_some_and(|h| h.cancel.is_cancelled())
    };

    match turn_result {
        Ok(outcome) => {
            let content = outcome.final_text;
            principal
                .run_failures
                .clear(&crate::principal::run_failure::conversation_key(
                    dm_channel.as_ref(),
                    &session_id,
                ));
            // Phase 11: the reply's durable home is the peer's DM
            // channel (principal-authored).
            let extras = post_dm_reply(
                channel_port.as_ref(),
                &principal,
                dm_channel.as_ref(),
                &content,
            )
            .await;
            // Peer-recall artifact: the peer's latest session is the
            // child (Phase 7); future turns recall it via
            // `find_latest_session_for_peer`.
            host.principal_manager()
                .record_peer_recall(&principal, &peer, &session_id, &content)
                .await;
            // The client is sent the reply as it was posted: without the
            // quiet marker, and empty for a turn that posted nothing.
            let content = crate::principal::quiet_reply::postable(&content, false)
                .unwrap_or_default()
                .to_string();
            let final_packet = match response_kind {
                PrincipalSendResponseKind::Streaming => ResponsePacket::PrincipalSentDone {
                    request_id,
                    content,
                    options: extras.options,
                    ask: extras.ask,
                },
                PrincipalSendResponseKind::OneShot => ResponsePacket::PrincipalSent {
                    request_id,
                    content,
                },
            };
            send_response(sink, final_packet).await?;
            // Emit the run summary (tool errors + token usage) before
            // the terminator `Done`. ADR-042 keeps per-event tool /
            // usage details off the streaming wire; this is the
            // end-of-run opt-in. Old CLIs tolerate unknown variants
            // via `_ => {}` fallthroughs, so additive-only is safe.
            let summary = ResponsePacket::RunSummary {
                request_id,
                iterations: iteration,
                usage: usage.clone(),
                tool_errors: steps.take_tool_errors(),
            };
            send_response(sink, summary).await?;
            let done = ResponsePacket::Done {
                request_id,
                success: true,
                error: None,
            };
            send_response(sink, done).await?;

            // Gap-2: drain any steering messages that arrived during the
            // final-iteration drain and start a successor run for each.
            // The agentic loop only drains the inbox at the top of every
            // iteration, so a `Steer` push that races with the final
            // answer was acknowledged (`Done { success: true }`) but
            // never consumed. Without this handoff, the message would
            // silently sit in the daemon's per-session inbox until the
            // next unrelated run touches the same session.
            //
            // `peek_inbox` is non-lazy-creating: if no entry exists for
            // this session yet, the predecessor never inserted one and
            // there is nothing to drain. This is the desired behaviour
            // — a Steer push that arrived before the predecessor's
            // first drain would already have been consumed by the
            // loop.
            //
            // After a stop, only what was written after it; its note and
            // completions wait for the next run, as when it ended early.
            let pending_steering = if user_stopped {
                drain_written_after_stop(host.inbox_registry(), &session_id).await
            } else {
                drain_pending_steering(host, &session_id).await
            };
            for msg in pending_steering {
                run_steering_successor(
                    host,
                    sink,
                    request_id,
                    &principal,
                    Arc::clone(&turns),
                    &session_id,
                    peer.clone(),
                    permission_subject.clone(),
                    msg,
                    override_model.clone(),
                    channel_port.clone(),
                    dm_channel.clone(),
                )
                .await?;
            }

            // P0-2/§6.1b: async-task completions that raced the
            // predecessor's final iteration are still queued (the drain
            // above now leaves them in place). Drive chained successor
            // turns until the inbox is empty — each successor's
            // first-iteration drain injects the queued completions — so
            // a completed background task gets its follow-up turn even
            // though no user message is coming. Bounded so a successor
            // that keeps producing completions cannot chain forever;
            // anything left after the bound waits for the idle wake
            // hook or the next ingress.
            let mut chained = 0u8;
            const MAX_POST_RUN_WAKE_CHAIN: u8 = 4;
            loop {
                let inbox_nonempty = match host.inbox_registry().peek_inbox(&session_id).await {
                    Some(inbox) => !inbox.is_empty().await,
                    None => false,
                };
                if user_stopped || !inbox_nonempty || chained >= MAX_POST_RUN_WAKE_CHAIN {
                    break;
                }
                chained += 1;
                run_steering_successor(
                    host,
                    sink,
                    request_id,
                    &principal,
                    Arc::clone(&turns),
                    &session_id,
                    peer.clone(),
                    permission_subject.clone(),
                    SteeringMessage::new(crate::async_exec::executor::wake::WAKE_TURN_MARKER),
                    override_model.clone(),
                    channel_port.clone(),
                    dm_channel.clone(),
                )
                .await?;
            }
        }
        Err(e) => {
            // Distinguish a user stop from a real failure: when the
            // run's cancel token was fired (by `PrincipalStop`), the
            // stop handler already posted a `⏹ stopped by user`
            // marker to the DM channel — don't record it as a failure,
            // and surface a clean "stopped by user" instead of the
            // executor's internal "Subagent was cancelled". The registry entry is still
            // present here (`_run_guard` drops at function end).
            let message = if user_stopped {
                "stopped by user".to_string()
            } else {
                e.to_string()
            };
            // ADR-089 D5: the failure is kept beside the conversation —
            // `principal_log` and `peko log` show it — never posted into
            // it, where the next turn would read it.
            if !user_stopped {
                principal.run_failures.record(
                    &crate::principal::run_failure::conversation_key(
                        dm_channel.as_ref(),
                        &session_id,
                    ),
                    crate::principal::run_failure::RunFailure::new(&e),
                );
            }
            // ADR-089 D2: the run parked — the message will be answered
            // when it continues. Say so instead of the raw error.
            let parked = principal.parking.get(&session_id).filter(|_| !user_stopped);
            let message = match &parked {
                Some(parked) => format!(
                    "[queued] {}",
                    crate::principal::parking::waiting_notice(&name, parked)
                ),
                None => message,
            };
            // Emit any accumulated tool errors + usage even on
            // failure — thin consumers still want to know "did any
            // tools fail?" before they see the failure banner.
            let summary = ResponsePacket::RunSummary {
                request_id,
                iterations: iteration,
                usage: usage.clone(),
                tool_errors: steps.take_tool_errors(),
            };
            send_response(sink, summary).await?;
            // A parked run is not answered yet, as a queued message isn't:
            // no Error packet, just the `[queued]` Done.
            if parked.is_none() {
                let response = ResponsePacket::Error {
                    request_id,
                    message: message.clone(),
                };
                send_response(sink, response).await?;
            }
            let done = ResponsePacket::Done {
                request_id,
                success: false,
                error: Some(message),
            };
            send_response(sink, done).await?;

            // What was written meanwhile was queued for the run that was
            // ending; answer it now that it has ended. After a stop, only
            // what was written after it. A parked run takes it in when it
            // continues.
            let written = if user_stopped {
                drain_written_after_stop(host.inbox_registry(), &session_id).await
            } else if parked.is_none() {
                drain_pending_steering(host, &session_id).await
            } else {
                Vec::new()
            };
            for msg in written {
                run_steering_successor(
                    host,
                    sink,
                    request_id,
                    &principal,
                    Arc::clone(&turns),
                    &session_id,
                    peer.clone(),
                    permission_subject.clone(),
                    msg,
                    override_model.clone(),
                    channel_port.clone(),
                    dm_channel.clone(),
                )
                .await?;
            }
        }
    }
    // What was written during the last of these turns.
    if let Some(port) = channel_port {
        crate::daemon::session_leftovers::settle_late(
            turns,
            Arc::clone(host.inbox_registry()),
            port,
            principal.id.clone(),
            session_id,
        )
        .await;
    }
    Ok(())
}

/// ADR-089 D5: what a conversation's page says about its last run — the
/// last failure, and when a parked run continues.
fn run_failure_info(
    failure: Option<crate::principal::run_failure::RunFailure>,
    parked: Option<crate::principal::parking::ParkedRun>,
) -> Option<RunFailureInfo> {
    match (failure, parked) {
        (failure, Some(parked)) => Some(RunFailureInfo {
            at: failure.as_ref().map_or(parked.since, |f| f.at).to_rfc3339(),
            kind: parked.kind.clone(),
            message: failure.map_or(parked.message.clone(), |f| f.message),
            next_attempt_at: Some(parked.next_attempt_at.to_rfc3339()),
        }),
        (Some(failure), None) => Some(RunFailureInfo {
            at: failure.at.to_rfc3339(),
            kind: failure.kind,
            message: failure.message,
            next_attempt_at: None,
        }),
        (None, None) => None,
    }
}

/// Phase 11: post the principal's reply (or a failure trace) to the
/// peer's DM channel. Warn-only inside `post_peer_dm_reply`; a no-op
/// when port/channel are absent.
/// Byte cap for a tool step's `input` / `output` on the stream.
const TOOL_STEP_CAP: usize = 1024;

/// Turns a run's tool and thinking events into stream packets.
///
/// The owner sees each call's input and output (redacted with the
/// ledger's [`Redactor`](crate::security::ledger::redact::Redactor) and
/// capped) and the thinking; anyone else sees tool names and status
/// only — a peko's results and reasoning can quote its owner's private
/// context. Failed calls are collected for the run's `RunSummary`.
struct StreamSteps {
    owner_view: bool,
    redactor: Arc<crate::security::ledger::redact::Redactor>,
    /// `tool_id` → tool name, from `ToolStart`, for `ToolEnd`.
    tool_names: HashMap<String, String>,
    tool_errors: Vec<ToolErrorEntry>,
    /// Whether this iteration's thinking already went out as deltas, so
    /// a final full-text `Thinking` event is not sent twice.
    thinking_streamed: bool,
}

impl StreamSteps {
    fn new(owner_view: bool, redactor: Arc<crate::security::ledger::redact::Redactor>) -> Self {
        Self {
            owner_view,
            redactor,
            tool_names: HashMap::new(),
            tool_errors: Vec::new(),
            thinking_streamed: false,
        }
    }

    fn new_iteration(&mut self) {
        self.thinking_streamed = false;
    }

    fn take_tool_errors(&mut self) -> Vec<ToolErrorEntry> {
        std::mem::take(&mut self.tool_errors)
    }

    /// The packet for a `ToolStart` / `ToolEnd` / `Thinking` event, or
    /// `None` when nothing goes on the stream for it.
    fn packet(
        &mut self,
        request_id: u64,
        event: AgenticEvent,
    ) -> Option<(ResponsePacket, &'static str)> {
        match event {
            AgenticEvent::ToolStart {
                tool_id,
                name,
                params,
                ..
            } => {
                self.tool_names.insert(tool_id.clone(), name.clone());
                let input = self.owner_view.then(|| {
                    crate::security::ledger::redact::head(
                        &self.redactor.params(&params).to_string(),
                        TOOL_STEP_CAP,
                    )
                });
                Some((
                    ResponsePacket::PrincipalSentToolStart {
                        request_id,
                        tool_id,
                        name,
                        input,
                    },
                    "PrincipalSentToolStart",
                ))
            }
            AgenticEvent::ToolEnd {
                tool_id,
                result,
                success,
                duration_ms,
                ..
            } => {
                let name = self
                    .tool_names
                    .get(&tool_id)
                    .cloned()
                    .unwrap_or_else(|| tool_id.clone());
                let text = match &result {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !success {
                    self.tool_errors.push(ToolErrorEntry {
                        tool_id: tool_id.clone(),
                        tool_name: Some(name.clone()),
                        error_message: self.redactor.text(&text).chars().take(200).collect(),
                    });
                }
                let output = self.owner_view.then(|| {
                    let excerpt =
                        crate::security::ledger::excerpt(&text, &result, &self.redactor).excerpt;
                    crate::security::ledger::redact::head(&excerpt, TOOL_STEP_CAP)
                });
                Some((
                    ResponsePacket::PrincipalSentToolEnd {
                        request_id,
                        tool_id,
                        name,
                        success,
                        duration_ms,
                        output,
                    },
                    "PrincipalSentToolEnd",
                ))
            }
            AgenticEvent::Thinking { text, is_delta, .. } => {
                if !self.owner_view || text.is_empty() {
                    return None;
                }
                if is_delta {
                    self.thinking_streamed = true;
                } else if self.thinking_streamed {
                    return None;
                }
                Some((
                    ResponsePacket::PrincipalSentThinking {
                        request_id,
                        delta: text,
                    },
                    "PrincipalSentThinking",
                ))
            }
            _ => None,
        }
    }
}

/// Post the reply on the DM; returns the suggested replies (ADR-093)
/// and questions (ADR-114) that went with it.
async fn post_dm_reply(
    port: Option<&Arc<dyn ChannelPort>>,
    principal: &Principal,
    dm_channel: Option<&ChannelId>,
    text: &str,
) -> crate::principal::reply_options::ReplyExtras {
    match (port, dm_channel) {
        (Some(port), Some(dm)) => post_peer_dm_reply(port, &principal.id, dm, text).await,
        _ => Default::default(),
    }
}

/// Drain any steering messages queued in the session's inbox. Only
/// `AsyncInboxItem::Steering` items are taken; completion envelopes
/// stay queued (P0-2, 2026-09-27 — the inbox is shared with the
/// async-task executor, and the previous `drain_all` + filter silently
/// destroyed any completion that raced the final iteration).
async fn drain_pending_steering(
    host: &dyn PrincipalHost,
    session_id: &str,
) -> Vec<SteeringMessage> {
    let Some(inbox) = host.inbox_registry().peek_inbox(session_id).await else {
        return Vec::new();
    };
    inbox
        .drain_steering()
        .await
        .into_iter()
        .map(|env| SteeringMessage {
            id: env.id,
            content: env.content,
            queued_at: env.queued_at,
            from_peer: env.from_peer,
        })
        .collect()
}

/// Run a successor agent for a steering message that landed during the
/// predecessor's final-iteration drain. Emits one
/// `PrincipalSentSuccessor` packet per successor content. The steered
/// user turn was already posted to the peer's DM channel by the
/// ingress path (`drive_principal_ingress`), so
/// only the principal's response is posted here (Phase 11; the
/// `channel_port` / `dm_channel` pair comes from the predecessor's
/// ingress resolution).
///
/// Phase 7: the successor runs in the same peer-child session as the
/// predecessor (`child_id`), driven via the shared `PeerChildTurns`
/// bundle — the retired root router is no longer involved. The
/// successor registers in `streaming_runs` under the same session-id
/// key as the predecessor (permit-guaranteed unique) with a fresh
/// cancel token, so it is interruptible like any other run.
#[allow(clippy::too_many_arguments)]
async fn run_steering_successor(
    host: &dyn PrincipalHost,
    sink: &dyn ResponseSink,
    predecessor_request_id: u64,
    principal: &Arc<Principal>,
    turns: Arc<crate::principal::child_turns::PeerChildTurns>,
    child_id: &str,
    peer: ActorRef,
    authority: ActorRef,
    steering: SteeringMessage,
    override_model: Option<String>,
    channel_port: Option<Arc<dyn ChannelPort>>,
    dm_channel: Option<ChannelId>,
) -> anyhow::Result<()> {
    let session_id = child_id;
    // The predecessor's `_permit_guard` was dropped when its spawned
    // task completed, so the per-session permit is now free. We
    // re-acquire it to keep the same serial-queue contract as the
    // initial run. A second `principal_send*` for the same peer
    // arriving during this successor run queues behind us.
    let _permit_guard = match host.inbox_registry().try_acquire_run(session_id).await {
        Some(g) => g,
        None => {
            // Another message got in between and its turn is going: this
            // one waits in the inbox, for that turn to take in or for
            // whoever started it to answer.
            if steering.from_peer {
                let inbox = host.inbox_registry().get_or_create(session_id).await;
                inbox.push(steering.into()).await;
            }
            return Ok(());
        }
    };

    let channel = ChannelContext {
        kind: ChannelKind::Cli,
        // The successor run is the per-session serial-queue continuation
        // of a streamed conversation; flag it as streaming for parity
        // with the predecessor's channel even though it emits only one
        // `PrincipalSentSuccessor` (no chunks).
        streaming: true,
    };

    let successor_id = next_successor_request_id();

    // Permission-check parity with the predecessor: the shared builder
    // is the single gate. The assembled context is otherwise unused —
    // the turn runs in the peer child via `PeerChildTurns`. ADR-057:
    // the authority (grant-matching subject) may differ from the
    // attribution peer for local callers on pekohub-logged-in runtimes.
    if let Err(e) = host
        .principal_manager()
        .build_router_context_as(
            principal,
            peer.clone(),
            authority.clone(),
            steering.content.clone(),
            channel,
            override_model.clone(),
        )
        .await
    {
        let error = ResponsePacket::Error {
            request_id: predecessor_request_id,
            message: format!("Failed to build successor router context: {e}"),
        };
        send_response(sink, error).await?;
        return Ok(());
    }

    // `Lifecycle{Error}` events from the successor's run are captured
    // here (the sink below drops everything else) so a swallowed
    // mid-run failure — an `Ok` outcome with empty text, see the
    // rescue in `run_principal_send` — still surfaces as a failure
    // notice instead of an empty successor reply. Bound outside the
    // match scrutinee so the completion branch can read it.
    let run_error = Arc::new(Mutex::new(None::<String>));
    let run_error_sink = Arc::clone(&run_error);
    let outcome_result = {
        // Register in `streaming_runs` under the same session key as
        // the predecessor (the permit guarantees one run per session,
        // and the predecessor's entry is still present — we overwrite
        // it) so `peko stop` / Ctrl-C can cancel a successor like any
        // other run. The guard removes the entry on every return path
        // below; the predecessor's own guard drops after all
        // successors complete, so ordering is safe.
        let cancel = tokio_util::sync::CancellationToken::new();
        let run_handle = StreamingRunHandle {
            principal_name: principal.name().await,
            cancel: cancel.clone(),
            interrupt_acked: Arc::new(tokio::sync::Notify::new()),
        };
        {
            let runs_registry = host.streaming_runs();
            let mut runs = runs_registry.lock().unwrap();
            runs.insert(session_id.to_string(), run_handle);
        }
        let _run_guard = StreamingRunGuard {
            registry: host.streaming_runs(),
            session_id: session_id.to_string(),
        };
        // ADR-078: the successor acts for the same peer, re-derived so
        // a grant change between turns applies.
        let driver = turns.driver(&peer, &peer).await;
        let acting_for = turns
            .root_stamp(
                Some(&driver),
                session_id,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        // `drive_turn_streaming` with an event sink that drops
        // everything except `Lifecycle{Error}` (captured in the
        // hoisted `run_error` above).
        turns
            .drive_turn_streaming(
                session_id,
                &steering.content,
                Arc::new(move |event| {
                    if let AgenticEvent::Lifecycle {
                        phase: peko_engine::LifecyclePhase::Error,
                        error: Some(msg),
                        ..
                    } = event
                    {
                        *run_error_sink.lock().unwrap() = Some(msg);
                    }
                }),
                Some(cancel),
                override_model,
                acting_for,
            )
            .await
    };
    let outcome = match outcome_result {
        Ok(o) => o,
        Err(e) => {
            principal.run_failures.record(
                &crate::principal::run_failure::conversation_key(dm_channel.as_ref(), session_id),
                crate::principal::run_failure::RunFailure::new(&e),
            );
            let error = ResponsePacket::Error {
                request_id: predecessor_request_id,
                message: format!("Successor run failed: {e:?}"),
            };
            send_response(sink, error).await?;
            return Ok(());
        }
    };

    let content = outcome.final_text;

    // Swallowed-failure rescue (mirrors `run_principal_send`): empty
    // text + a captured `Lifecycle{Error}` means the run failed
    // upstream — record it beside the conversation (ADR-089 D5) and
    // surface an Error packet instead of an empty successor reply.
    if content.trim().is_empty() {
        let captured = run_error.lock().unwrap().clone();
        if let Some(msg) = captured {
            principal.run_failures.record(
                &crate::principal::run_failure::conversation_key(dm_channel.as_ref(), session_id),
                crate::principal::run_failure::RunFailure::new(&anyhow::anyhow!(msg.clone())),
            );
            let error = ResponsePacket::Error {
                request_id: predecessor_request_id,
                message: format!("Successor run failed: {msg}"),
            };
            send_response(sink, error).await?;
            return Ok(());
        }
    }

    principal
        .run_failures
        .clear(&crate::principal::run_failure::conversation_key(
            dm_channel.as_ref(),
            session_id,
        ));
    post_dm_reply(
        channel_port.as_ref(),
        principal,
        dm_channel.as_ref(),
        &content,
    )
    .await;
    host.principal_manager()
        .record_peer_recall(principal, &peer, session_id, &content)
        .await;

    let packet = ResponsePacket::PrincipalSentSuccessor {
        predecessor_request_id,
        request_id: successor_id,
        content,
    };
    send_response(sink, packet).await?;
    Ok(())
}

/// Mint a fresh synthetic `request_id` for a successor run. Successor
/// runs are introduced when steering messages arrive during the
/// final-iteration drain (Gap-2); they register in `streaming_runs`
/// under the session-id key like any run. The id is purely for
/// client-side correlation on the `PrincipalSentSuccessor` packet —
/// runs are stopped by (principal, peer) via `PrincipalStop`, never
/// by id. Salted with a process-local offset so they cannot collide
/// with client-minted ids even on a busy daemon.
fn next_successor_request_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    // 2^63 is the boundary between client-minted and successor-minted
    // ids. Client ids are sequential from 1 per IPC connection
    // (`ipc/client.rs`), so the high bit is a safe differentiator.
    const SUCCESSOR_BASE: u64 = 1u64 << 63;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    SUCCESSOR_BASE.wrapping_add(n)
}

/// Resolve a Principal by name, loading it from disk if it has not yet
/// been loaded into the daemon's in-memory manager.
async fn load_principal(host: &dyn PrincipalHost, name: &str) -> Option<Arc<Principal>> {
    let manager = host.principal_manager();
    if let Some(principal) = manager.get_by_name(name).await {
        return Some(principal);
    }

    // Phase A: prefer the typed resolver from the host so
    // every call here agrees with the layout used by the
    // daemon-side `PrincipalManager` and the IPC create path.
    let resolver = host.path_resolver();
    let config_path = resolver.principal_layout(name).shared.config_file;
    if config_path.exists() {
        if let Err(e) = manager.load(&config_path).await {
            warn!(
                "Failed to load peko '{}' from {}: {}",
                name,
                config_path.display(),
                e
            );
            return None;
        }
    }

    manager.get_by_name(name).await
}

/// Build a snapshot packager from the principal's typed tier layout.
async fn build_principal_packager(
    host: &dyn PrincipalHost,
    name: &str,
) -> anyhow::Result<crate::registry::packaging::PrincipalPackager> {
    let principal = load_principal(host, name)
        .await
        .ok_or_else(|| anyhow::anyhow!("Peko '{}' not found", name))?;
    let config = principal.config.read().await.clone();
    let did = config
        .did
        .as_ref()
        .map(|d| d.0.clone())
        .ok_or_else(|| anyhow::anyhow!("Peko '{}' has no identity DID", name))?;

    // Phase A: every packager path is read from the typed layout.
    // `roles_dir` is the Shared tier; `sessions_dir` is the Local
    // tier. The legacy `memory_dir` knob is gone — sessions are
    // exported from `local.sessions_dir` directly, and the principal's
    // memory index (`local.memory_index`) is not part of the
    // portable bundle.
    // ADR-056: the Shared-tier workspace root and the Local-tier
    // root are threaded in so full-snapshot exports can collect the
    // workspace tooling (tools/skills/mcp/hooks/kb) and the
    // identity-bearing local state (cron/plans).
    let resolver = host.path_resolver();
    let layout = resolver.principal_layout(name);
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use secrecy::ExposeSecret;
    let vault = host.principal_manager().signing_vault()?;
    let secret = vault
        .get_principal_identity_private_key(&format!("{did}#keys-1"))
        .ok_or_else(|| anyhow::anyhow!("Peko signing key is unavailable"))?;
    let seed: [u8; 32] = BASE64
        .decode(secret.expose_secret())?
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid peko signing key length"))?;
    let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
    let identity = peko_identity::Identity::from_keypair(peko_identity::KeyPair {
        verifying_key: signing_key.verifying_key(),
        signing_key,
    });
    anyhow::ensure!(
        identity.did == did,
        "Peko signing key does not match its identity"
    );

    let portable = portable_export(host, &principal, &layout).await?;
    Ok(
        crate::registry::packaging::PrincipalPackager::new(config.clone(), identity)
            .with_roles_dir(&layout.shared.roles_dir)
            .with_sessions_dir(&layout.local.sessions_dir)
            .with_workspace_dir(&layout.shared.root)
            .with_local_root(&layout.local.root)
            .with_portable(portable),
    )
}

/// Transfer `name` to `owner` (ADR-081 D4). Only the current owner may
/// transfer — the terminal is the local user, so the operator transfers
/// exactly the principals the local user owns. Grants and policy sections
/// are unchanged. Audited at Security severity.
///
/// Hub records an online principal's owner, so an online principal is
/// transferred on Hub — to a Hub user — and the local config takes the new
/// owner only from Hub's confirmation. An offline principal is transferred
/// here.
/// What a transfer did: moved the principal, or (online, through PekoHub)
/// offered it to the new owner, who accepts on PekoHub.
#[derive(Debug, PartialEq)]
enum Transfer {
    Done(ActorRef),
    Offered(String),
}

async fn transfer_principal(
    host: &dyn PrincipalHost,
    caller: &CallerContext,
    name: &str,
    owner: ActorRef,
) -> anyhow::Result<Transfer> {
    use crate::common::identifiers::validate_agent_name;
    validate_agent_name(name)
        .map_err(|e| anyhow::anyhow!("[unsafe_name] invalid peko name: {e}"))?;
    anyhow::ensure!(
        owner.is_session_peer() && owner.route_runtime().is_none(),
        "The new owner must be a user, visitor, or principal of this runtime or Hub"
    );
    let manager = host.principal_manager();
    let principal = load_principal(host, name)
        .await
        .ok_or_else(|| anyhow::anyhow!("Peko '{name}' not found"))?;
    let keys = host_keys(host);
    let previous = principal.config.read().await.owner.clone();
    anyhow::ensure!(
        keys.same_actor(&caller.subject(), &previous),
        "[permission_denied] only the peko's owner can transfer it"
    );
    host.authority_for(caller)
        .shared_config_write_for_name(name)
        .await
        .map_err(|e| anyhow::anyhow!("[permission_denied] {e}"))?;
    let online_owner = match &manager.channel_port() {
        Some(port)
            if port
                .actor_info(&ActorRef::from(&principal.id))
                .await
                .hub_id
                .is_some() =>
        {
            // The rule registration and Hub move approval use: an online
            // principal's owner is a Hub user account.
            let next = port.actor_info(&owner).await;
            let account = next.hub_id.filter(|_| next.kind == "user").ok_or_else(|| {
                anyhow::anyhow!("An online peko's owner must have a PekoHub account")
            })?;
            Some(account)
        }
        _ => None,
    };
    let owner = match online_owner {
        Some(account) => {
            let dispatcher = host.tunnel_dispatcher().await.ok_or_else(|| {
                anyhow::anyhow!(
                    "An online peko is transferred through PekoHub; connect the tunnel first"
                )
            })?;
            match dispatcher.transfer_online(name, &account).await? {
                crate::tunnel::dispatcher::TransferOutcome::Transferred => {
                    principal.config.read().await.owner.clone()
                }
                crate::tunnel::dispatcher::TransferOutcome::Offered(message) => {
                    if let Some(audit) = host.observability() {
                        audit
                            .audit_security_with_caller(
                                Some(&caller.subject()),
                                "principal.owner_transfer_offered",
                                Some(&principal.id.0),
                                serde_json::json!({
                                    "from": previous.canonical_address(),
                                    "to": owner.canonical_address(),
                                }),
                            )
                            .await?;
                    }
                    return Ok(Transfer::Offered(message));
                }
            }
        }
        None => {
            manager
                .update_config(name, |config| config.owner = owner.clone())
                .await?;
            owner
        }
    };
    if let Some(audit) = host.observability() {
        audit
            .audit_security_with_caller(
                Some(&caller.subject()),
                "principal.owner_transfer",
                Some(&principal.id.0),
                serde_json::json!({
                    "from": previous.canonical_address(),
                    "to": owner.canonical_address(),
                }),
            )
            .await?;
    }
    Ok(Transfer::Done(owner))
}

/// What leaves with the snapshot (ADR-081 D6): the Hub routes of the
/// actors its state references, and its channel memberships.
async fn portable_export(
    host: &dyn PrincipalHost,
    principal: &crate::principal::Principal,
    layout: &crate::common::paths::PrincipalLayout,
) -> anyhow::Result<crate::registry::packaging::principal_packager::PortableExport> {
    use crate::registry::packaging::portable::referenced_actors;
    let manager = host.principal_manager();
    let source_runtime = manager.runtime_did().to_string();
    let Some(port) = manager.channel_port() else {
        return Ok(
            crate::registry::packaging::principal_packager::PortableExport {
                source_runtime,
                ..Default::default()
            },
        );
    };
    let config = principal.config.read().await.clone();
    let policy = tokio::fs::read_to_string(
        layout
            .shared
            .root
            .join(crate::security::policy::POLICY_FILE),
    )
    .await
    .ok();
    let access = tokio::fs::read_to_string(
        layout
            .shared
            .root
            .join(crate::security::access::ACCESS_FILE),
    )
    .await
    .ok();
    let cron = tokio::fs::read(layout.local.cron_dir.join("schedule.toml"))
        .await
        .ok();
    let mut hub_routes = std::collections::HashMap::new();
    for subject in referenced_actors(
        &config,
        policy.as_deref(),
        access.as_deref(),
        cron.as_deref(),
    ) {
        let actor = port.actor_info(&subject).await;
        if let Some(hub) = &actor.hub_id {
            if let Ok(route) = format!("{}:hub:{hub}", actor.kind).parse() {
                hub_routes.insert(subject.canonical_address(), route);
            }
        }
    }
    let mut channels = Vec::new();
    let mut dm_logs = Vec::new();
    for channel in port.list_for_principal(&principal.id).await? {
        let participants: Vec<_> = port
            .participants(&channel)
            .await?
            .into_iter()
            .map(|actor| {
                serde_json::json!({
                    "address": actor.address,
                    "hub_id": actor.hub_id,
                    "kind": actor.kind,
                    "identity_key": actor.identity_key,
                })
            })
            .collect();
        // ADR-095 D4: where the other members live, so a DM reattaches
        // on the destination before either side speaks.
        let remote: Vec<_> = port
            .members_with_attribution(&channel)
            .await?
            .into_iter()
            .filter_map(|m| {
                m.runtime_id.map(|runtime| {
                    serde_json::json!({ "runtime_id": runtime, "principal_id": m.principal })
                })
            })
            .collect();
        let kind = port.conversation_kind(&channel).await?;
        if kind == peko_channel::ConversationKind::Dm {
            dm_logs.push((
                channel.as_str().to_string(),
                dm_log(&*port, &channel).await?,
            ));
        }
        channels.push(serde_json::json!({
            "channel": channel,
            "participants": participants,
            "kind": kind,
            "binding": port.binding_for(&channel, &principal.id).await?.map(|b| b.session),
            "remote": remote,
        }));
    }
    Ok(
        crate::registry::packaging::principal_packager::PortableExport {
            source_runtime,
            hub_routes,
            channels: Some(serde_json::to_vec_pretty(&channels)?),
            dm_logs,
        },
    )
}

/// A DM's posts as a snapshot carries them (ADR-095 D4): one JSON post a
/// line, oldest first, each as it would leave in a history page — authors
/// by their Hub address where they have one, no local paths.
async fn dm_log(
    port: &dyn peko_channel::ChannelPort,
    channel: &peko_channel::ChannelId,
) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    for event in port
        .peek(channel, &peko_channel::Checkpoint::zero())
        .await?
    {
        let peko_channel::ChannelEvent::Posted {
            author,
            msg_id: Some(_),
            ..
        } = &event
        else {
            continue;
        };
        let subject = author
            .parse::<ActorRef>()
            .unwrap_or_else(|_| ActorRef::Principal(author.clone().into()));
        let wire = port
            .actor_info(&subject)
            .await
            .hub_address()
            .unwrap_or_else(|| author.clone());
        serde_json::to_writer(&mut out, &peko_channel::portable_post(event, wire))?;
        out.push(b'\n');
    }
    Ok(out)
}

/// Export a Principal to a `.peko` package on disk — a
/// full-existence snapshot (ADR-056).
async fn export_principal_package(
    host: &dyn PrincipalHost,
    name: &str,
    output: Option<String>,
) -> anyhow::Result<std::path::PathBuf> {
    let packager = build_principal_packager(host, name).await?;

    let opts = crate::registry::packaging::PrincipalExportOptions {
        output_path: output,
        description: None,
    };
    packager.export(opts).await
}

fn extract_agent_names_from_package(
    files: &std::collections::HashMap<String, Vec<u8>>,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for path in files.keys() {
        // ADR-064: the role layer is `roles/`; legacy packages ship
        // `agents/` — both are recognized.
        let rest = match path
            .strip_prefix("roles/")
            .or_else(|| path.strip_prefix("agents/"))
        {
            Some(rest) => rest,
            None => continue,
        };
        if rest.is_empty() {
            continue;
        }
        // `roles/<name>.md`       -> `<name>`
        // `roles/<name>/ROLE.md`  -> `<name>`
        let name = if rest.eq_ignore_ascii_case("ROLE.md") || rest.eq_ignore_ascii_case("AGENT.md")
        {
            continue;
        } else if let Some(parent) = std::path::Path::new(rest).parent() {
            let file_name = std::path::Path::new(rest)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(rest);
            if file_name.eq_ignore_ascii_case("ROLE.md")
                || file_name.eq_ignore_ascii_case("AGENT.md")
            {
                parent
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| rest.to_string())
            } else {
                std::path::Path::new(rest)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| rest.to_string())
            }
        } else {
            std::path::Path::new(rest)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| rest.to_string())
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.sort();
    names
}

/// Preview shape extracted from a `.peko` package before import.
async fn preview_principal_import(
    host: &dyn PrincipalHost,
    file_path: &std::path::Path,
    new_name: Option<String>,
    force: bool,
    rotate_keys: bool,
) -> anyhow::Result<PrincipalImportPreview> {
    let unpackager = crate::registry::packaging::PrincipalUnpackager::new(
        file_path,
        host.config_dir(),
        host.data_dir(),
    );
    let (manifest, files, validation) = unpackager.inspect_detailed().await?;
    if !rotate_keys {
        let target = new_name.as_deref().unwrap_or(&manifest.name);
        unpackager.ensure_not_hosted(&files, target, force)?;
    }

    let inventory =
        crate::registry::packaging::ExecutableInventory::from_files(&manifest.did, &files);
    let manifest_checksum =
        crate::registry::packaging::PrincipalManifest::compute_checksum(&files["manifest.toml"]);
    let name = new_name.unwrap_or_else(|| manifest.name.clone());
    let agents = extract_agent_names_from_package(&files);
    let validation_errors: Vec<String> =
        validation.errors.iter().map(|e| format!("{e:?}")).collect();
    let validation_warnings: Vec<String> = validation
        .warnings
        .iter()
        .map(|w| format!("{w:?}"))
        .collect();

    Ok(PrincipalImportPreview {
        name,
        version: manifest.peko_version,
        did: manifest.did,
        description: manifest.description,
        agents,
        inventory,
        manifest_checksum,
        validation_errors,
        validation_warnings,
    })
}

/// Import a `.peko` package and register it with the manager.
async fn import_principal_package(
    host: &dyn PrincipalHost,
    caller: &peko_auth::caller::CallerContext,
    file_path: &std::path::Path,
    new_name: Option<String>,
    force: bool,
    expected_manifest_checksum: Option<String>,
    rotate_keys: bool,
) -> anyhow::Result<crate::registry::packaging::PrincipalImportResult> {
    let unpackager = crate::registry::packaging::PrincipalUnpackager::new(
        file_path,
        host.config_dir(),
        host.data_dir(),
    )
    .with_identity_vault(host.principal_manager().signing_vault()?);
    // ADR-066 P2/D1: no capability negotiation — the caller's subject
    // is projected into the unpackager so the agent-prompt + identity
    // writes use ownership checks through RuntimeAuthority.
    let opts = crate::registry::packaging::PrincipalImportOptions {
        new_name,
        rotate_keys,
        force,
        expected_manifest_checksum,
        caller_subject: caller.subject().clone(),
        observability: host.observability(),
        ..Default::default()
    };
    let result = unpackager.import(opts).await?;

    // Load the freshly imported principal into the in-memory manager.
    let resolver = PathResolver::with_dirs(host.config_dir(), host.data_dir(), host.cache_dir());
    let config_path = resolver.principal_layout(&result.name).shared.config_file;
    if let Err(e) = host.principal_manager().load(&config_path).await {
        warn!(
            "Imported principal '{}' but failed to load it: {}",
            result.name, e
        );
    } else {
        replace_missing_picture(host, &result.name).await;
        restore_carried_dms(host, &result.name).await;
    }

    Ok(result)
}

/// A peko that was on PekoHub where it came from is put there from this
/// computer (ADR-081 D7: one online copy, the last one registered). PekoHub
/// does not take an imported copy's word that it is hosted here, so
/// without this a moved peko stayed offline until its owner ran
/// `peko register`. `exposure` is how it was registered where it came
/// from. Returns what to tell the owner.
async fn bring_imported_online(
    host: &dyn PrincipalHost,
    name: &str,
    exposure: peko_auth::Exposure,
) -> String {
    let flag = match exposure {
        peko_auth::Exposure::Private => "--private",
        _ => "--public",
    };
    let retry = format!("`peko register {name} {flag}`");
    let Some(dispatcher) = host.tunnel_dispatcher().await else {
        return format!(
            "It was on PekoHub and is not online here: this computer is not connected to \
             PekoHub. Once it is, run {retry}."
        );
    };
    match dispatcher.register_principal(name, exposure.into()).await {
        Ok(_) => "It is on PekoHub from this computer now; a copy left on another computer \
                  stays offline."
            .into(),
        Err(e) => {
            warn!(principal = %name, "imported peko not registered on PekoHub: {e:#}");
            format!("It was on PekoHub and is not online here ({e}). Run {retry} to put it there.")
        }
    }
}

/// ADR-137 D9: a snapshot made without its peko's picture (the file is
/// missing) gets a random preset instead of an avatar nothing can draw.
async fn replace_missing_picture(host: &dyn PrincipalHost, name: &str) {
    let manager = host.principal_manager();
    let Some(principal) = manager.get_by_name(name).await else {
        return;
    };
    let missing = {
        let config = principal.config.read().await;
        config
            .identity
            .avatar
            .as_deref()
            .and_then(crate::principal::avatar::hash_in)
            .is_some_and(|hash| {
                crate::principal::avatar::load(&principal.workspace_path, hash).is_none()
            })
    };
    if missing {
        let preset = crate::principal::config::random_avatar_preset();
        if let Err(e) = manager
            .update_config(name, |config| config.identity.avatar = Some(preset))
            .await
        {
            warn!(principal = %name, "could not replace a missing picture: {e}");
        }
    }
}

/// ADR-095 D4: once the imported principal is loaded (its actor key is
/// registered, so pair ids come out right), replay the DMs its snapshot
/// carried. A failure leaves the DMs to reattach as before (ADR-081 D6).
async fn restore_carried_dms(host: &dyn PrincipalHost, name: &str) {
    let manager = host.principal_manager();
    let (Some(port), Some(principal)) = (manager.channel_port(), manager.get_by_name(name).await)
    else {
        return;
    };
    let Some(key) = principal.config.read().await.actor_key.clone() else {
        return;
    };
    let local_root = host.path_resolver().principal_layout(name).local.root;
    match crate::registry::packaging::dm_restore::restore_dms(
        &*port,
        &principal.id,
        &key,
        &local_root,
        manager.runtime_did(),
    )
    .await
    {
        Ok(done) if !done.restored.is_empty() || !done.skipped.is_empty() => {
            tracing::info!(
                principal = name,
                restored = done.restored.len(),
                skipped = done.skipped.len(),
                "carried DMs restored"
            );
        }
        Ok(_) => {}
        Err(e) => warn!(principal = name, "carried DMs not restored: {e}"),
    }
}

// ─── peko log read path ───────────────────────────────────────────────

/// Resolution shared by `read_principal_log` and
/// `handle_principal_log_watch`: in-memory principal lookup, the
/// `Chat` grant, the ADR-042 peer-privacy rule, the peer child
/// session scan, and the DM-channel binding lookup.
/// `port: None` means non-daemon context (no channel port attached);
/// `channel: None` means the peer has never messaged (no child or no
/// provisioned channel).
struct ResolvedLogThread {
    principal: Arc<Principal>,
    target_peer: ActorRef,
    port: Option<Arc<dyn ChannelPort>>,
    channel: Option<ChannelId>,
}

async fn resolve_log_thread(
    host: &dyn PrincipalHost,
    name: &str,
    peer: Option<ActorRef>,
    caller: &ActorRef,
    operator: bool,
) -> Result<ResolvedLogThread, PrincipalLogError> {
    // ── Resolve the principal ─────────────────────────────────────
    let manager = host.principal_manager();
    let principal = manager
        .get_by_name(name)
        .await
        .ok_or_else(|| PrincipalLogError::NotFound(format!("Peko '{name}' not loaded")))?;

    // ── Build the resource for permission gating ──────────────────
    let (owner, permissions, exposure) = {
        let cfg = principal.config.read().await;
        (cfg.owner.clone(), cfg.permissions.clone(), cfg.exposure)
    };
    let resource = Resource::Principal {
        name: name.to_string(),
        owner: owner.clone(),
        permissions,
        exposure,
    };

    // ── Chat permission ───────────────────────────────────────────
    if !operator
        && check_permission(&resource, Permission::Chat, caller, &*host_keys(host)).is_err()
    {
        return Err(PrincipalLogError::Forbidden(format!(
            "caller '{caller}' lacks Chat permission on peko '{name}'"
        )));
    }

    // ── Resolve the target peer ───────────────────────────────────
    // Default is the principal's owner (the owner-root view). A
    // caller who isn't the owner and didn't supply `--peer` is
    // asking for the owner's thread and is rejected by the privacy
    // check below.
    let target_peer = peer.unwrap_or_else(|| caller.clone());

    if !target_peer.is_session_peer() {
        return Err(PrincipalLogError::Forbidden(format!(
            "subject '{target_peer}' is not a session peer"
        )));
    }

    // ── Peer-privacy match ────────────────────────────────────────
    if !operator && *caller != target_peer && *caller != owner {
        return Err(PrincipalLogError::Forbidden(
            "you can only read your own conversation; ask the owner to read on your behalf"
                .to_string(),
        ));
    }

    // No channel port (non-daemon context) ⇒ no channel to resolve.
    let Some(port) = manager.channel_port() else {
        return Ok(ResolvedLogThread {
            principal,
            target_peer,
            port: None,
            channel: None,
        });
    };

    // Resolve the peer's DM channel via the peer child's binding path.
    // A peer that has never messaged has no child and no channel.
    let mut session_manager = peko_session::manager::SessionManager::new()
        .with_sessions_dir_internal(principal.memory.sessions_dir());
    let metas = session_manager
        .list_all_sessions(false)
        .await
        .map_err(|e| PrincipalLogError::Internal(format!("session listing failed: {e}")))?;
    let channel = match crate::principal::peer_children::find_dm_child(
        &metas,
        &principal.id,
        &target_peer,
        &manager.channel_port().expect("conversation channel store"),
    )
    .await
    {
        Some(child_id) => {
            match metas
                .iter()
                .find(|m| m.session_id.to_string() == child_id)
                .and_then(|m| m.slug.clone())
            {
                Some(slug) => find_peer_dm_channel(&port, &principal.id, &format!("/{slug}"))
                    .await
                    .map_err(|e| {
                        PrincipalLogError::Internal(format!("DM channel lookup failed: {e}"))
                    })?,
                None => None,
            }
        }
        None => None,
    };

    Ok(ResolvedLogThread {
        principal,
        target_peer,
        port: Some(port),
        channel,
    })
}

/// The principal whose log is being read, in the forms its own channel
/// rows can carry.
pub(super) struct LogSelf {
    /// Legacy raw-id author (`prin_…`).
    raw_author: String,
    /// The principal's channel address (`principal:local:prin_…`, or its
    /// Hub address once registered) — the author form ADR-081 posts use.
    address: String,
    /// Sender reported for the principal's rows.
    subject: ActorRef,
    /// Display name rendered for the principal's rows.
    name: String,
    /// The principal's workspace; attachment paths are relative to it.
    workspace: std::path::PathBuf,
    /// The channel's file store, where files that crossed runtimes are
    /// kept by digest (ADR-094).
    files_dir: Option<std::path::PathBuf>,
}

impl LogSelf {
    pub(super) async fn of(
        principal: &Principal,
        port: &Arc<dyn ChannelPort>,
        channel: &peko_channel::ChannelId,
    ) -> Self {
        let address = port
            .actor_info(&ActorRef::from(&principal.id))
            .await
            .address;
        Self {
            raw_author: principal.id.to_string(),
            address,
            subject: ActorRef::Principal((principal.did().await).into()),
            name: principal.name().await,
            workspace: principal.workspace_path.clone(),
            files_dir: port.files_dir(channel).await.ok(),
        }
    }
}

/// Map a `Posted` channel event onto the `PrincipalLogMessage` chat
/// shape: the principal's raw-id author becomes
/// `ActorRef::Principal(did)`, anything else parses as an ActorRef wire
/// form with a `ActorRef::User` fallback (mirrored `x@runtime` authors).
/// The principal's own rows (raw id or channel address) also carry its
/// name as `sender_name`, so `peko log` shows `my-peko:` rather than an
/// address. Attachment paths become absolute (ADR-088 D3); suggested
/// replies pass through (ADR-093).
/// Unparseable timestamps surface as "now".
pub(super) fn map_posted_to_log_message(
    id: String,
    author: &str,
    at: &str,
    text: String,
    attachments: Vec<peko_protocol::channel::Attachment>,
    card: PostCard,
    me: &LogSelf,
) -> PrincipalLogMessage {
    let parsed_at = chrono::DateTime::parse_from_rfc3339(at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let (sender, own) = if author == me.raw_author {
        (me.subject.clone(), true)
    } else {
        (
            ActorRef::from_str(author).unwrap_or(ActorRef::User(author.into())),
            author == me.address,
        )
    };
    let sender_name = own.then(|| me.name.clone());
    PrincipalLogMessage {
        schema_version: PRINCIPAL_LOG_SCHEMA_VERSION,
        id,
        sender,
        timestamp: parsed_at,
        text,
        correlation_id: None,
        sender_name,
        // ADR-094: a file from another runtime has no path until it
        // arrives; its row then names the channel's stored copy.
        attachments: attachments
            .into_iter()
            .map(|a| peko_protocol::channel::Attachment {
                path: crate::principal::attachments::locate(
                    Some(&me.workspace),
                    me.files_dir.as_deref(),
                    &a,
                )
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
                ..a
            })
            .collect(),
        options: card.options,
        msg_id: card.msg_id,
        ask: card.ask,
        answers: card.answers,
        reply_to: card.reply_to,
        reactions: card.reactions,
        notice: card.notice,
        about: card.about,
    }
}

/// What a log row carries from its post besides text and files:
/// suggested replies (ADR-093), questions and answers (ADR-114), and
/// the stable id a client names when it answers.
#[derive(Default)]
pub(super) struct PostCard {
    pub options: Vec<String>,
    pub msg_id: Option<String>,
    pub ask: Option<peko_protocol::channel::Ask>,
    pub answers: Option<peko_protocol::channel::Answers>,
    /// ADR-126: the message it replies to, and the reactions on it.
    pub reply_to: Option<String>,
    pub reactions: Vec<peko_channel::Reaction>,
    /// ADR-148: the runtime's notice this post shows.
    pub notice: Option<peko_protocol::channel::Notice>,
    /// ADR-155 D3: what the message is about.
    pub about: Option<peko_protocol::channel::About>,
}

async fn read_principal_log(
    host: &dyn PrincipalHost,
    name: &str,
    peer: Option<ActorRef>,
    limit: Option<usize>,
    since_secs: Option<u64>,
    cursor: Option<String>,
    query: Option<String>,
    author: Option<String>,
    caller: ActorRef,
    operator: bool,
    max_bytes: usize,
) -> Result<PrincipalLogResponse, PrincipalLogError> {
    let resolved = resolve_log_thread(host, name, peer, &caller, operator).await?;
    let principal = resolved.principal;
    let target_peer = resolved.target_peer;

    // ── Read one DM-channel page (Phase 11) ─────────────────────
    // The peer conversation's durable home is now the peer's DM
    // channel (`principal::peer_dm`), not the runtime chat log: this
    // view walks the channel's `Posted` events. Session internals
    // (tool calls, thinking, compactions, provider roles) never appear
    // in this surface — only `Posted` rows are mapped. Pre-Phase-11
    // chat-log history stays on disk unread (accepted; Phase 13
    // decides migration).
    let effective_limit = limit.unwrap_or(50).clamp(1, 1000);
    let cutoff = since_secs.map(|s| Utc::now() - chrono::Duration::seconds(s as i64));

    let empty_page = || PrincipalLogResponse {
        name: name.to_string(),
        peer: target_peer.clone(),
        messages: Vec::new(),
        next_cursor: None,
        has_more: false,
        run_failure: None,
        parked: None,
        channel: None,
    };

    // No channel port (non-daemon context) ⇒ empty page + debug log.
    let Some(port) = resolved.port else {
        tracing::debug!(
            principal = %name,
            "peko log: no channel port attached; returning empty page"
        );
        return Ok(empty_page());
    };
    let Some(channel) = resolved.channel else {
        return Ok(empty_page());
    };

    // Page the DM channel from the tail via `peek_tail`. The store
    // parses only the returned lines (the older prefix is a byte
    // scan), so a `peko log` page no longer decodes the whole
    // channel history. A page can come back short of
    // `effective_limit` chat rows even when older history exists —
    // `Created`/`MemberJoined` lines occupy line numbers but don't
    // map to messages, and `--since` filters — so the fill loop
    // walks further back until the page is full or the log is
    // exhausted (bounded, so a hostile filter can't pin the daemon).
    let me = LogSelf::of(&principal, &port, &channel).await;
    // Optional search predicates: case-insensitive text substring +
    // exact raw-author match. Both apply while paging, so a filtered
    // read keeps walking older pages until the page fills or the log
    // is exhausted.
    let needle = query.as_deref().map(str::to_lowercase);
    let author_address = match author.as_deref() {
        Some(reference) => Some(
            port.resolve_actor(reference)
                .await
                .map_err(|e| PrincipalLogError::Internal(e.to_string()))?
                .address,
        ),
        None => None,
    };
    let author_filter = author_address.as_deref();

    // The cursor is a raw line number: return rows strictly older.
    if let Some(c) = cursor.as_deref() {
        c.parse::<u64>()
            .map_err(|_| PrincipalLogError::BadCursor(format!("invalid cursor: {c}")))?;
    }
    let mut before: Option<String> = cursor.clone();

    const MAX_FILL_PAGES: usize = 10;
    // ADR-126: the reactions on the thread's messages, folded once.
    let reactions = port.reactions(&channel).await.unwrap_or_default();
    let mut collected: Vec<(u64, PrincipalLogMessage)> = Vec::new();
    let mut older_available = false;
    for _ in 0..MAX_FILL_PAGES {
        let page = port
            .peek_tail(&channel, effective_limit, before.as_ref())
            .await
            .map_err(|e| PrincipalLogError::Internal(format!("channel read failed: {e}")))?;
        older_available = page.has_more;
        if page.events.is_empty() {
            break;
        }
        let page_oldest = page.events.first().map(|(line, _)| line.clone());
        // The store keys events by line number; skip anything that
        // doesn't parse rather than failing the whole page.
        let mut rows: Vec<(u64, PrincipalLogMessage)> = Vec::new();
        for (line, event) in page.events {
            let ChannelEvent::Posted {
                author,
                text,
                at,
                attachments,
                options,
                msg_id,
                ask,
                answers,
                reply_to,
                notice,
                about,
                react: None,
                ..
            } = event
            else {
                continue;
            };
            let Ok(line_num) = line.parse::<u64>() else {
                continue;
            };
            // Search predicates apply to the raw channel row (author
            // wire form + text), before display mapping.
            if let Some(n) = needle.as_deref() {
                if !text.to_lowercase().contains(n) {
                    continue;
                }
            }
            if let Some(want) = author_filter {
                if author != want {
                    continue;
                }
            }
            let message = map_posted_to_log_message(
                format!("chan_{line_num}"),
                &author,
                &at,
                text,
                attachments,
                PostCard {
                    reactions: msg_id
                        .as_deref()
                        .map(|id| reactions.on(id))
                        .unwrap_or_default(),
                    options,
                    msg_id,
                    ask,
                    answers,
                    reply_to,
                    notice,
                    about,
                },
                &me,
            );
            // The `since` cutoff admits unparseable timestamps (surfaced
            // as "now" by the mapper — now ≥ cutoff).
            if let Some(cut) = cutoff {
                if message.timestamp < cut {
                    continue;
                }
            }
            rows.push((line_num, message));
        }
        // This page is OLDER than everything collected so far.
        rows.append(&mut collected);
        collected = rows;
        if collected.len() >= effective_limit || !older_available {
            break;
        }
        before = page_oldest;
    }

    // Keep the newest `effective_limit` rows (returned oldest→newest).
    // The cursor for the next page is the oldest returned line number.
    let start = collected.len().saturating_sub(effective_limit);
    let mut trimmed = start > 0;
    let mut page = collected.split_off(start);
    // The page must also fit in one packet for this client: long
    // messages make a page of fewer rows, and the cursor carries on from
    // there. (A page over the packet size used to be sent to no one.)
    let sizes: Vec<usize> = page
        .iter()
        .map(|(_, m)| serde_json::to_vec(m).map_or(0, |b| b.len()))
        .collect();
    let keep = crate::ipc::send_response::newest_that_fit(&sizes, max_bytes);
    if keep < page.len() {
        page = page.split_off(page.len() - keep);
        trimmed = true;
    }
    if let [(_, only)] = page.as_mut_slice() {
        cut_to_fit(only, max_bytes);
    }
    let has_more = trimmed || older_available;
    let next_cursor = if has_more {
        page.first().map(|(line, _)| line.to_string())
    } else {
        None
    };
    let messages = page.into_iter().map(|(_, m)| m).collect();

    Ok(PrincipalLogResponse {
        name: name.to_string(),
        peer: target_peer,
        messages,
        next_cursor,
        has_more,
        // ADR-089 D5: the conversation's last failed run, beside it.
        run_failure: principal.run_failures.get(&channel.0),
        parked: principal.parking.for_conversation(&channel.0),
        channel: Some(channel.clone()),
    })
}

/// A message too long for a page by itself is shown cut, and says so.
fn cut_to_fit(message: &mut PrincipalLogMessage, max_bytes: usize) {
    let size = |m: &PrincipalLogMessage| serde_json::to_vec(m).map_or(0, |b| b.len());
    if size(message) <= max_bytes {
        return;
    }
    let whole = std::mem::take(&mut message.text);
    let mut end = whole.len().min(max_bytes);
    loop {
        while !whole.is_char_boundary(end) {
            end -= 1;
        }
        message.text = format!(
            "{}\n… (cut here: the message is {} bytes, too long to show whole)",
            &whole[..end],
            whole.len()
        );
        if end == 0 || size(message) <= max_bytes {
            return;
        }
        end /= 2;
    }
}

// ─── peko log --watch stream ────────────────────────────────────────

/// Server-side handler for `RequestPacket::PrincipalLogWatch` — the
/// privacy-checked sibling of `ChannelEventsWatch` (ADR-042). Same
/// resolution + privacy rule as `read_principal_log`; failures map to
/// the same `[kind]`-prefixed `Error` packets. Unlike the raw watch,
/// a thread that doesn't exist yet is an error (`[not_found]`) — a
/// DM channel is provisioned on first contact, so "watch before first
/// contact" has nothing to subscribe to.
async fn handle_principal_log_watch(
    request_id: u64,
    name: &str,
    peer: Option<ActorRef>,
    since_cursor: Option<String>,
    caller: &CallerContext,
    host: &dyn PrincipalHost,
    sink: &dyn ResponseSink,
) -> anyhow::Result<()> {
    let caller_subject = caller.subject();
    let resolved =
        match resolve_log_thread(host, name, peer, &caller_subject, caller.is_operator()).await {
            Ok(r) => r,
            Err(e) => {
                let message = match e {
                    PrincipalLogError::NotFound(msg) => format!("[not_found] {msg}"),
                    PrincipalLogError::Forbidden(msg) => format!("[forbidden] {msg}"),
                    PrincipalLogError::BadCursor(msg) => format!("[bad_cursor] {msg}"),
                    PrincipalLogError::Internal(msg) => format!("[internal_error] {msg}"),
                };
                send_response(
                    sink,
                    ResponsePacket::Error {
                        request_id,
                        message,
                    },
                )
                .await?;
                return Ok(());
            }
        };

    let (Some(port), Some(channel)) = (resolved.port, resolved.channel) else {
        let response = ResponsePacket::Error {
            request_id,
            message: format!(
                "[not_found] no conversation thread for peer '{}' on principal '{name}' yet",
                resolved.target_peer
            ),
        };
        send_response(sink, response).await?;
        return Ok(());
    };

    // Cursor semantics: the log command's line-number cursor — replay
    // rows with line number STRICTLY greater than it. `None` replays
    // the whole thread. Malformed cursors are rejected like the read
    // path's.
    let since_line: u64 = match since_cursor.as_deref() {
        Some(c) => match c.parse::<u64>() {
            Ok(n) => n,
            Err(_) => {
                let response = ResponsePacket::Error {
                    request_id,
                    message: format!("[bad_cursor] invalid cursor: {c}"),
                };
                send_response(sink, response).await?;
                return Ok(());
            }
        },
        None => 0,
    };

    run_principal_log_watch(
        request_id,
        &resolved.principal,
        port,
        channel,
        since_line,
        sink,
    )
    .await
}

/// Replay + live-forward loop for `PrincipalLogWatch`. Wire shape:
/// zero or more `PrincipalLogAppended` packets interleaved with
/// `Heartbeat` ticks; no terminal `Done` (the stream ends on client
/// disconnect, daemon shutdown, or a lagged-broadcast `Error`).
///
/// Ordering: subscribe BEFORE the replay peek so an event posted in
/// between can't fall through the gap (the raw `ChannelEventsWatch`
/// peeks first and has that gap). Events posted in the
/// subscribe→peek window then arrive twice — once in the replay, once
/// on the broadcast — so live events are deduped against the replayed
/// `(author, at, text)` tuples (broadcast events carry no line
/// number; the residual risk is a same-author same-second duplicate
/// post, accepted at DM-channel scale).
async fn run_principal_log_watch(
    request_id: u64,
    principal: &Arc<Principal>,
    port: Arc<dyn ChannelPort>,
    channel: ChannelId,
    since_line: u64,
    sink: &dyn ResponseSink,
) -> anyhow::Result<()> {
    let mut rx = port.subscribe_events(&channel).await;

    // Replay rows strictly newer than the cursor, oldest→newest.
    let events = match port
        .peek_with_ids(&channel, &peko_channel::Checkpoint::zero())
        .await
    {
        Ok(events) => events,
        Err(e) => {
            let response = ResponsePacket::Error {
                request_id,
                message: format!("[internal_error] log watch replay failed: {e}"),
            };
            send_response(sink, response).await?;
            return Ok(());
        }
    };
    let me = LogSelf::of(principal, &port, &channel).await;
    let mut replayed: Vec<(String, String, String)> = Vec::new();
    for (line, event) in events {
        // ADR-126 D2: a reaction is never a row; the thread's next read
        // shows it on its message.
        let ChannelEvent::Posted {
            author,
            text,
            at,
            attachments,
            options,
            msg_id,
            ask,
            answers,
            reply_to,
            notice,
            about,
            react: None,
            ..
        } = event
        else {
            continue;
        };
        let Ok(line_num) = line.parse::<u64>() else {
            continue;
        };
        if line_num <= since_line {
            continue;
        }
        replayed.push((author.clone(), at.clone(), text.clone()));
        let message = map_posted_to_log_message(
            format!("chan_{line_num}"),
            &author,
            &at,
            text,
            attachments,
            PostCard {
                options,
                msg_id,
                ask,
                answers,
                reply_to,
                notice,
                about,
                ..PostCard::default()
            },
            &me,
        );
        let packet = ResponsePacket::PrincipalLogAppended {
            request_id,
            message,
        };
        if send_response(sink, packet).await.is_err() {
            // Client disconnected mid-replay — drop the stream.
            return Ok(());
        }
    }

    // Heartbeat ticker: the CLI applies a per-packet idle timeout
    // (`CLI_TIMEOUT_SECS`, 60s) to this stream, and a quiet thread
    // emits nothing — ticking every `HEARTBEAT_INTERVAL_SECS` keeps
    // the stream alive (same pattern as the send-stream handler).
    let mut heartbeat = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ChannelEvent::Posted {
                    author, text, at, attachments, options, msg_id, ask, answers, reply_to,
                    notice, about, react: None, ..
                }) => {
                    // Skip events already covered by the replay
                    // (subscribe→peek overlap window).
                    let tuple = (author.clone(), at.clone(), text.clone());
                    if let Some(pos) = replayed.iter().position(|t| *t == tuple) {
                        replayed.remove(pos);
                        continue;
                    }
                    // Live rows have no store line number (the
                    // broadcast event doesn't carry one), so they get
                    // a generated `chat_*` id rather than the read
                    // path's `chan_<line>` — watch consumers don't
                    // page, so the id is display-only here.
                    let message = map_posted_to_log_message(
                        format!("chat_{}", uuid::Uuid::new_v4().simple()),
                        &author,
                        &at,
                        text,
                        attachments,
                        PostCard {
                            options,
                            msg_id,
                            ask,
                            answers,
                            reply_to,
                            notice,
                            about,
                            ..PostCard::default()
                        },
                        &me,
                    );
                    let packet = ResponsePacket::PrincipalLogAppended { request_id, message };
                    if send_response(sink, packet).await.is_err() {
                        // Sink closed (client disconnected).
                        return Ok(());
                    }
                }
                // Non-`Posted` events (joins, pins, …) are not part of
                // the log surface.
                Ok(_) => {}
                // `Lagged` means the receiver fell behind the
                // broadcast buffer — tell the client to resync and
                // close, mirroring the raw watch.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let response = ResponsePacket::Error {
                        request_id,
                        message: format!(
                            "log watch lagged; re-run peko log --watch (skipped {skipped} events)"
                        ),
                    };
                    let _ = send_response(sink, response).await;
                    return Ok(());
                }
                // `Closed` — every sender dropped (daemon shutdown).
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    return Ok(());
                }
            },
            _ = heartbeat.tick() => {
                let beat = ResponsePacket::Heartbeat { request_id };
                if send_response(sink, beat).await.is_err() {
                    return Ok(());
                }
            }
        }
    }
}

/// Most tool calls `principal_setup_status` returns: the newest ones.
const SETUP_STATUS_STEPS: usize = 30;

/// A peko's first turn and setup so far (ADR-104 D4, ADR-106), for its
/// owner.
async fn setup_status(
    request_id: u64,
    name: String,
    principal: &Principal,
    schedule: &std::path::Path,
    missing_model: Option<String>,
) -> ResponsePacket {
    use crate::principal::setup_status;
    principal.reload_config_if_changed().await;
    let (boot_state, setup, bootstrap) = {
        let config = principal.config.read().await;
        (
            config.boot_state(),
            crate::principal::seed::tidy_setup(&config.intent.setup),
            config.bootstrap.clone().filter(|b| !b.is_empty()),
        )
    };
    let ledger_dir = crate::security::ledger::dir_for_sessions(&principal.memory.sessions_dir());
    let workspace = principal.workspace_path.clone();
    let local = setup_status::local_root(&principal.memory.sessions_dir());
    let schedule = schedule.to_path_buf();
    let steps_listed = setup.clone();
    let organized = boot_state == crate::principal::config::BootState::Organized;
    let bootstrap_then = bootstrap.as_ref().map(|b| b.then.as_str().to_string());
    let bootstrap_local = local.clone();
    let (steps, report, results, scheduled, first_turn_error, bootstrap_steps) =
        tokio::task::spawn_blocking(move || {
            let mut steps = setup_status::steps(&ledger_dir);
            let skip = steps.len().saturating_sub(SETUP_STATUS_STEPS);
            steps.drain(..skip);
            let scheduler = peko_cron::CronScheduler::new(&schedule).ok();
            let scheduled = scheduler.as_ref().is_some_and(setup_status::is_under_way);
            let first_turn_error = scheduler
                .as_ref()
                .filter(|_| !organized)
                .and_then(crate::principal::genesis::first_turn_failure);
            (
                steps,
                setup_status::report(&workspace),
                setup_status::results(&workspace, &local, &steps_listed),
                scheduled,
                first_turn_error,
                bootstrap
                    .map(|config| {
                        crate::principal::bootstrap::steps_with_state(
                            &config,
                            &crate::principal::bootstrap::load(&bootstrap_local),
                        )
                    })
                    .unwrap_or_default(),
            )
        })
        .await
        .unwrap_or_default();
    ResponsePacket::PrincipalSetupStatus {
        request_id,
        name,
        boot_state: serde_json::to_value(boot_state)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        running: principal.main_run.is_running(),
        setup,
        steps: steps
            .into_iter()
            .map(|step| crate::ipc::packet::SetupStepInfo {
                call_id: step.call_id,
                tool: step.tool,
                line: step.line,
                outcome: step.outcome,
            })
            .collect(),
        report,
        setup_state: setup_status::state(&results, scheduled)
            .as_str()
            .to_string(),
        results: results
            .into_iter()
            .map(|result| crate::ipc::packet::SetupResultInfo {
                step: result.step,
                status: result.status.as_str().to_string(),
                note: result.note,
            })
            .collect(),
        first_turn_error,
        bootstrap: bootstrap_steps
            .into_iter()
            .map(|step| crate::ipc::packet::BootstrapStepInfo {
                name: step.name,
                status: step.state.as_str().to_string(),
                exit_code: step.exit_code,
                note: step.note,
                output: step.output,
            })
            .collect(),
        bootstrap_then,
        missing_model,
    }
}

/// The model `principal`'s turns need and this computer doesn't have: the
/// id it is set to when that is not an enabled model of the catalog, or
/// `""` when it is set to none. `None` when its model is there (or there
/// is no catalog to ask).
async fn missing_model(host: &dyn PrincipalHost, principal: &Principal) -> Option<String> {
    // Issue #818: while its seed's commands have yet to run, it needs no
    // model: they come first, and may be what sets one up.
    let local = crate::principal::setup_status::local_root(&principal.memory.sessions_dir());
    if crate::principal::bootstrap::pending(
        principal.config.read().await.bootstrap.as_ref(),
        &local,
    ) {
        return None;
    }
    let resolver = host.principal_manager().llm_resolver()?;
    let pinned = principal.config.read().await.preferred_model_id.clone();
    match pinned.filter(|id| !id.trim().is_empty()) {
        None => Some(String::new()),
        Some(id) if resolver.catalog().get_enabled(&id).await.is_none() => Some(id),
        Some(_) => None,
    }
}

/// Schedule the first turn again for a peko still setting itself up whose
/// first turn failed (it is otherwise tried again only at the next boot).
/// Whether one was scheduled.
async fn rearm_first_turn(principal: &Principal, schedule: &std::path::Path) -> bool {
    let config = principal.config.read().await.clone();
    let schedule = schedule.to_path_buf();
    tokio::task::spawn_blocking(move || {
        peko_cron::CronScheduler::new(&schedule).and_then(|scheduler| {
            crate::principal::genesis::rearm_first_turn(&scheduler, &config, chrono::Utc::now())
        })
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|r| r)
    .unwrap_or_else(|e| {
        warn!("could not schedule the first turn again: {e:#}");
        false
    })
}

/// Schedule a setup turn for `principal` (ADR-106), or say why not.
async fn setup_run_refusal(
    name: &str,
    principal: &Principal,
    schedule: &std::path::Path,
) -> Option<String> {
    // The owner may have just edited the step list: the turn is briefed
    // from the file as it is now, not as it was loaded.
    principal.reload_config_if_changed().await;
    let config = principal.config.read().await.clone();
    if config.boot_state() != crate::principal::config::BootState::Organized {
        // A first turn that failed is tried again now; one scheduled or
        // running is left to finish.
        if rearm_first_turn(principal, schedule).await {
            return None;
        }
        return Some(format!(
            "peko '{name}' is still on its first turn; setup runs after it"
        ));
    }
    if crate::principal::seed::tidy_setup(&config.intent.setup).is_empty() {
        return Some(format!(
            "peko '{name}' lists no setup steps (`[intent] setup` in its peko.toml)"
        ));
    }
    let started = peko_cron::CronScheduler::new(schedule).and_then(|scheduler| {
        crate::principal::setup_status::start(
            &scheduler,
            &config,
            &principal.workspace_path,
            &crate::principal::setup_status::local_root(&principal.memory.sessions_dir()),
        )
    });
    match started {
        Ok(true) => None,
        Ok(false) => Some(format!(
            "a setup turn is already scheduled for peko '{name}'"
        )),
        Err(e) => Some(format!("could not schedule the setup turn: {e:#}")),
    }
}

/// Why a create is refused over what its seed brings (ADR-104 D3,
/// ADR-107): the seed lists setup steps or carries files, and the caller
/// did not say the person accepted them. The message lists both, so a
/// client can show them and send the request again with `accept_setup`.
fn setup_refusal(seed: Option<&crate::principal::seed::Seed>, accepted: bool) -> Option<String> {
    let seed = seed.filter(|seed| seed.needs_acceptance() && !accepted)?;
    Some(format!(
        "[setup_not_accepted] this seed changes this computer when the new peko is created, \
         and that has not been accepted.\n{}\nCreate it again with this accepted to go ahead.",
        seed.acceptance_listing()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-104: a seed's setup steps are refused until accepted, and the
    /// refusal carries them.
    #[test]
    fn a_seed_with_setup_steps_must_be_accepted() {
        let seed = crate::principal::seed::parse_seed(
            "name = \"ada\"\n[intent]\nsetup = [\"Install ripgrep\", \"Add the notes skill\"]\n",
        )
        .unwrap();
        let refusal = setup_refusal(Some(&seed), false).expect("refused");
        assert!(refusal.starts_with("[setup_not_accepted]"), "{refusal}");
        // ADR-107: files alone need accepting too, and are listed.
        let with_files = crate::principal::seed::parse_seed(
            "name = \"ada\"\n[files]\n\"mcp/x/server.json\" = \"{ \\\"command\\\": \\\"x\\\" }\"\n",
        )
        .unwrap();
        let listed = setup_refusal(Some(&with_files), false).expect("refused");
        assert!(listed.contains("  mcp/x/server.json ("), "{listed}");
        assert!(listed.contains("      { \"command\": \"x\" }"), "{listed}");
        assert!(setup_refusal(Some(&with_files), true).is_none());
        assert!(
            refusal.contains("  1. Install ripgrep\n  2. Add the notes skill"),
            "{refusal}"
        );
        assert!(setup_refusal(Some(&seed), true).is_none());

        let plain = crate::principal::seed::parse_seed("name = \"ada\"\n").unwrap();
        assert!(setup_refusal(Some(&plain), false).is_none());
        assert!(setup_refusal(None, false).is_none());
    }

    /// ADR-088 D3: a log row carries the post's attachments with paths
    /// made absolute against the principal's workspace.
    #[test]
    fn posted_rows_carry_attachments_with_absolute_paths_and_options() {
        let me = LogSelf {
            raw_author: "prin_abc".into(),
            address: "principal:local:prin_abc".into(),
            subject: ActorRef::Principal("did:peko:abc".into()),
            name: "my-peko".into(),
            workspace: "/w".into(),
            files_dir: None,
        };
        let row = map_posted_to_log_message(
            "chan_1".into(),
            "user:local:me",
            "2026-10-30T10:00:00Z",
            "look".into(),
            vec![peko_protocol::channel::Attachment {
                name: "photo.png".into(),
                path: "attachments/2026-10-30/ab12cd34-photo.png".into(),
                mime: "image/png".into(),
                size: 12,
                sha256: None,
            }],
            PostCard {
                options: vec!["Yes".into(), "Not yet".into()],
                about: Some(peko_protocol::channel::About {
                    channel_id: "dm_jun".into(),
                    msg_id: Some("msg_7".into()),
                }),
                ..PostCard::default()
            },
            &me,
        );
        assert_eq!(row.options, ["Yes", "Not yet"]);
        // ADR-155 D3: the row says what the message was about.
        assert_eq!(
            serde_json::to_value(&row).unwrap()["about"],
            serde_json::json!({"channel_id": "dm_jun", "msg_id": "msg_7"})
        );
        assert_eq!(row.attachments.len(), 1);
        assert_eq!(
            std::path::Path::new(&row.attachments[0].path),
            std::path::Path::new("/w/attachments/2026-10-30/ab12cd34-photo.png")
        );
        assert_eq!(row.attachments[0].name, "photo.png");
    }

    /// ADR-094: a file from another runtime names the channel's stored
    /// copy once it arrived, and no path before.
    #[test]
    fn rows_name_received_files_by_their_stored_copy() {
        let files = tempfile::tempdir().unwrap();
        let digest = "ab".repeat(32);
        let me = LogSelf {
            raw_author: "prin_abc".into(),
            address: "principal:local:prin_abc".into(),
            subject: ActorRef::Principal("did:peko:abc".into()),
            name: "my-peko".into(),
            workspace: "/w".into(),
            files_dir: Some(files.path().to_path_buf()),
        };
        let row = || {
            map_posted_to_log_message(
                "chan_1".into(),
                "user:hub:acct",
                "2026-11-04T10:00:00Z",
                "look".into(),
                vec![peko_protocol::channel::Attachment {
                    name: "photo.png".into(),
                    path: String::new(),
                    mime: "image/png".into(),
                    size: 2,
                    sha256: Some(digest.clone()),
                }],
                PostCard::default(),
                &me,
            )
        };
        assert_eq!(row().attachments[0].path, "");
        std::fs::create_dir_all(files.path().join(&digest)).unwrap();
        std::fs::write(files.path().join(&digest).join("photo.png"), "hi").unwrap();
        assert_eq!(
            std::path::Path::new(&row().attachments[0].path),
            files.path().join(&digest).join("photo.png")
        );
    }

    #[test]
    fn posted_rows_name_the_principal_and_address_everyone_else() {
        let me = LogSelf {
            raw_author: "prin_abc".into(),
            address: "principal:local:prin_abc".into(),
            subject: ActorRef::Principal("did:peko:abc".into()),
            name: "my-peko".into(),
            workspace: "/w".into(),
            files_dir: None,
        };
        let row = |author: &str| {
            map_posted_to_log_message(
                "chan_1".into(),
                author,
                "2026-10-24T10:00:00Z",
                "Hello!".into(),
                Vec::new(),
                PostCard::default(),
                &me,
            )
        };

        // ADR-081 posts carry the channel address; `sender` stays the
        // parsed address (unchanged `--json`), plus the name.
        let own = row("principal:local:prin_abc");
        assert_eq!(
            own.sender,
            ActorRef::from_str("principal:local:prin_abc").unwrap()
        );
        assert_eq!(own.sender_name.as_deref(), Some("my-peko"));

        let legacy = row("prin_abc");
        assert_eq!(legacy.sender, me.subject);
        assert_eq!(legacy.sender_name.as_deref(), Some("my-peko"));

        let user = row("user:local");
        assert_eq!(user.sender_name, None);
        let other = row("principal:local:prin_other");
        assert_eq!(other.sender_name, None);
    }

    #[test]
    fn extract_agent_names_handles_flat_and_nested_prompts() {
        let mut files = std::collections::HashMap::new();
        files.insert("agents/primary.md".to_string(), vec![]);
        files.insert("agents/researcher/AGENT.md".to_string(), vec![]);
        files.insert("agents/utils.toml".to_string(), vec![]);
        files.insert("config/peko.toml".to_string(), vec![]);

        let mut names = extract_agent_names_from_package(&files);
        names.sort();

        assert_eq!(names, vec!["primary", "researcher", "utils"]);
    }

    #[test]
    fn extract_agent_names_ignores_top_level_agent_md() {
        // A bare `agents/AGENT.md` is not a named prompt; skip it.
        let mut files = std::collections::HashMap::new();
        files.insert("agents/AGENT.md".to_string(), vec![]);
        files.insert("agents/primary.md".to_string(), vec![]);

        let names = extract_agent_names_from_package(&files);
        assert_eq!(names, vec!["primary"]);
    }

    /// ADR-081 D4: only the current owner transfers a principal, and the
    /// change is the owner's to make — not the operator's by position.
    mod transfer {
        use super::*;

        struct Host {
            manager: Arc<PrincipalManager>,
            resolver: PathResolver,
        }

        #[async_trait]
        impl PrincipalHost for Host {
            fn principal_manager(&self) -> &Arc<PrincipalManager> {
                &self.manager
            }
            fn streaming_runs(&self) -> Arc<Mutex<HashMap<String, StreamingRunHandle>>> {
                unimplemented!()
            }
            fn inbox_registry(&self) -> &Arc<peko_session::InboxRegistry> {
                unimplemented!()
            }
            fn config_dir(&self) -> std::path::PathBuf {
                self.resolver.config_dir().to_path_buf()
            }
            fn path_resolver(&self) -> PathResolver {
                self.resolver.clone()
            }
            fn data_dir(&self) -> std::path::PathBuf {
                unimplemented!()
            }
            fn cache_dir(&self) -> std::path::PathBuf {
                unimplemented!()
            }
            async fn tunnel_dispatcher(&self) -> Option<TunnelDispatcher> {
                None
            }
            fn runtime_signing_key(&self) -> Arc<ed25519_dalek::SigningKey> {
                unimplemented!()
            }
            fn invite_revocation_set(&self) -> Arc<crate::tunnel::InviteRevocationSet> {
                unimplemented!()
            }
            fn pekohub_base_url(&self) -> String {
                unimplemented!()
            }
        }

        #[tokio::test]
        #[serial_test::serial]
        async fn only_the_owner_transfers() {
            let temp = tempfile::TempDir::new().unwrap();
            std::env::set_var("PEKO_HOME", temp.path());
            peko_identity::init_test_env();
            let resolver = PathResolver::with_dirs(
                temp.path().join("config"),
                temp.path().join("data"),
                temp.path().join("cache"),
            );
            let manager = Arc::new(PrincipalManager::with_path_resolver(
                resolver.clone(),
                Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            ));
            manager
                .create(
                    serde_json::from_value(serde_json::json!({
                        "name": "mine", "preferred_model_id": "mock",
                        "owner": {"kind": "user", "id": "local"}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
            let host = Host {
                manager: manager.clone(),
                resolver,
            };
            let alice = ActorRef::User("hub:alice".into());

            let moved = transfer_principal(&host, &CallerContext::local(), "mine", alice.clone())
                .await
                .unwrap();
            assert_eq!(moved, Transfer::Done(alice.clone()));
            // The terminal no longer owns it, so it cannot take it back.
            let err = transfer_principal(
                &host,
                &CallerContext::local(),
                "mine",
                ActorRef::User("local".into()),
            )
            .await
            .unwrap_err();
            assert!(err.to_string().contains("only the peko's owner"), "{err}");
            // Foreign-qualified routes are never owners.
            let err = transfer_principal(
                &host,
                &CallerContext::from_jwt("alice".into()),
                "mine",
                ActorRef::User("local:local@did:key:zElsewhere".into()),
            )
            .await
            .unwrap_err();
            assert!(err.to_string().contains("new owner"), "{err}");
            let principal = manager.get_by_name("mine").await.unwrap();
            assert_eq!(principal.config.read().await.owner, alice);
        }

        /// ADR-081 D4: an online principal goes only to a Hub user — the
        /// owner registration and Hub move approval require — and only
        /// through Hub.
        #[tokio::test]
        #[serial_test::serial]
        async fn an_online_principal_transfers_only_to_a_hub_user() {
            let temp = tempfile::TempDir::new().unwrap();
            std::env::set_var("PEKO_HOME", temp.path());
            peko_identity::init_test_env();
            let resolver = PathResolver::with_dirs(
                temp.path().join("config"),
                temp.path().join("data"),
                temp.path().join("cache"),
            );
            let store = Arc::new(peko_channel::ChannelStore::new(
                peko_channel::ChannelConfig {
                    runtime_dir: resolver.runtime_dir(),
                    shared_dir: None,
                },
            ));
            let manager = Arc::new(
                PrincipalManager::with_path_resolver(
                    resolver.clone(),
                    Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
                    Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
                    crate::async_exec::executor::standalone_inbox_registry(),
                )
                .with_channel_port(store.clone()),
            );
            let principal = manager
                .create(
                    serde_json::from_value(serde_json::json!({
                        "name": "online", "preferred_model_id": "mock",
                        "owner": {"kind": "user", "id": "local"}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
            {
                let config = principal.config.read().await;
                store
                    .register_actor(
                        &ActorRef::from(&principal.id),
                        Some(&uuid::Uuid::new_v4().to_string()),
                        config.did.as_ref().map(|d| d.0.as_str()),
                        config.actor_key.as_deref(),
                        Some("online"),
                        peko_channel::Registration::Private,
                    )
                    .await
                    .unwrap();
            }
            let host = Host {
                manager: manager.clone(),
                resolver,
            };
            let hub_principal =
                ActorRef::Principal(peko_subject::Route::hub(uuid::Uuid::new_v4().to_string()));
            let err = transfer_principal(&host, &CallerContext::local(), "online", hub_principal)
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("must have a PekoHub account"),
                "{err}"
            );
            let local_peer = ActorRef::User("visitor-x".into());
            assert!(
                transfer_principal(&host, &CallerContext::local(), "online", local_peer)
                    .await
                    .is_err(),
                "a local-only actor cannot own an online peko"
            );
            // A Hub user is accepted, but the transfer is Hub's to make: with
            // no tunnel, nothing changes locally.
            let alice = ActorRef::User(peko_subject::Route::hub(uuid::Uuid::new_v4().to_string()));
            let err = transfer_principal(&host, &CallerContext::local(), "online", alice)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("through PekoHub"), "{err}");
            assert_eq!(
                principal.config.read().await.owner,
                ActorRef::User("local".into())
            );
        }

        /// ADR-078 D7: approval requests are listed and decided by the
        /// peko's owner only (`approval_list` / `approval_decide`).
        #[tokio::test]
        #[serial_test::serial]
        async fn only_the_owner_decides_approvals() {
            let temp = tempfile::TempDir::new().unwrap();
            std::env::set_var("PEKO_HOME", temp.path());
            peko_identity::init_test_env();
            let resolver = PathResolver::with_dirs(
                temp.path().join("config"),
                temp.path().join("data"),
                temp.path().join("cache"),
            );
            let manager = Arc::new(PrincipalManager::with_path_resolver(
                resolver.clone(),
                Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            ));
            manager
                .create(
                    serde_json::from_value(serde_json::json!({
                        "name": "mine", "preferred_model_id": "mock",
                        "owner": {"kind": "user", "id": "local"}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
            let host = Host { manager, resolver };

            assert!(owner_principal(&host, "mine", &CallerContext::local())
                .await
                .is_ok());
            let err = owner_principal(&host, "mine", &CallerContext::from_jwt("alice".into()))
                .await
                .err()
                .unwrap();
            assert!(err.starts_with("[forbidden]"), "{err}");
            let err = owner_principal(&host, "nobody", &CallerContext::local())
                .await
                .err()
                .unwrap();
            assert!(err.starts_with("[not_found]"), "{err}");
        }

        /// ADR-116: a secret request is answered by the owner on this
        /// computer; the value goes to the vault, the session that asked
        /// hears it was saved, and no response carries the value.
        #[tokio::test]
        #[serial_test::serial]
        async fn the_owner_answers_secret_requests_on_this_computer() {
            use crate::principal::secret_requests::{self, Target};
            let temp = tempfile::TempDir::new().unwrap();
            std::env::set_var("PEKO_HOME", temp.path());
            peko_identity::init_test_env();
            let resolver = PathResolver::with_dirs(
                temp.path().join("config"),
                temp.path().join("data"),
                temp.path().join("cache"),
            );
            let inbox = crate::async_exec::executor::standalone_inbox_registry();
            let manager = Arc::new(PrincipalManager::with_path_resolver(
                resolver.clone(),
                Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
                Arc::clone(&inbox),
            ));
            let principal = manager
                .create(
                    serde_json::from_value(serde_json::json!({
                        "name": "mine", "preferred_model_id": "mock",
                        "owner": {"kind": "user", "id": "local"}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
            let vault = Arc::new(crate::common::vault::Vault::for_test(
                &temp.path().join("vault"),
                "pass-phrase",
            ));
            secret_requests::install_secret_desk(
                Arc::clone(&vault),
                Arc::clone(&inbox),
                Arc::downgrade(&manager),
            );
            let record = secret_requests::request(
                &principal,
                Target::parse("GITHUB_TOKEN", None).unwrap(),
                "to open pull requests with gh",
                Some("sess-asker".into()),
            )
            .await
            .unwrap();
            let host = Host { manager, resolver };
            let local = CallerContext::local();
            let list = || RequestPacket::SecretList {
                request_id: 1,
                name: "mine".into(),
            };

            match handle_secret_request(&host, list(), &local).await.unwrap() {
                ResponsePacket::SecretList {
                    secrets, waiting, ..
                } => {
                    assert!(secrets.is_empty());
                    assert_eq!(waiting.len(), 1);
                    assert_eq!(waiting[0].id, record.id);
                    assert_eq!(waiting[0].secret, "GITHUB_TOKEN");
                    assert_eq!(waiting[0].kind, "peko");
                }
                other => panic!("unexpected {other:?}"),
            }
            // Not over PekoHub, and not by anyone but the owner.
            let remote = CallerContext::from_jwt("alice".into());
            let err = handle_secret_request(&host, list(), &remote)
                .await
                .unwrap_err();
            assert!(err.starts_with("[permission_denied]"), "{err}");

            let provide = RequestPacket::SecretProvide {
                request_id: 2,
                name: "mine".into(),
                id: record.id.clone(),
                value: crate::ipc::packet::SecretText("ghp_test_value_123".into()),
            };
            assert!(!format!("{provide:?}").contains("ghp_test_value_123"));
            let done = handle_secret_request(&host, provide.clone(), &local)
                .await
                .unwrap();
            assert!(!format!("{done:?}").contains("ghp_test_value_123"));
            let stored = vault
                .get_material_for(
                    &secret_requests::peko_namespace(&principal.id.0),
                    "GITHUB_TOKEN",
                )
                .unwrap()
                .unwrap();
            assert_eq!(
                secrecy::ExposeSecret::expose_secret(&stored),
                "ghp_test_value_123"
            );

            // The asking session hears it was saved, not the value.
            let items = inbox
                .get_or_create(&peko_session::inbox_key(&principal.id.0, "sess-asker"))
                .await
                .drain_all()
                .await;
            assert_eq!(items.len(), 1);
            let shown = format!("{items:?}");
            assert!(
                shown.contains("GITHUB_TOKEN") && shown.contains("saved"),
                "{shown}"
            );
            assert!(!shown.contains("ghp_test_value_123"));

            // Answered once.
            let err = handle_secret_request(&host, provide, &local)
                .await
                .unwrap_err();
            assert!(err.contains("no longer waiting"), "{err}");
            match handle_secret_request(&host, list(), &local).await.unwrap() {
                ResponsePacket::SecretList {
                    secrets, waiting, ..
                } => {
                    assert_eq!(secrets, vec!["GITHUB_TOKEN"]);
                    assert!(waiting.is_empty());
                }
                other => panic!("unexpected {other:?}"),
            }
            let deleted = RequestPacket::SecretDelete {
                request_id: 3,
                name: "mine".into(),
                secret: "GITHUB_TOKEN".into(),
            };
            match handle_secret_request(&host, deleted, &local).await.unwrap() {
                ResponsePacket::SecretDone { message, .. } => {
                    assert!(message.starts_with("Deleted"), "{message}");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    // IPC create leaves a missing or blank description empty, so the
    // genesis turn has the peko adopt its own (no "The <name> Principal").
    #[test]
    fn ipc_create_leaves_a_missing_description_for_the_peko() {
        let owner = ActorRef::User("local".into());
        for given in [None, Some(String::new()), Some("   ".into())] {
            let config = crate::principal::provision::default_config(
                "juno",
                given,
                owner.clone(),
                "mock".into(),
            );
            assert_eq!(config.identity.description, None);
            assert_eq!(config.identity.display_name.as_deref(), Some("juno"));
            assert_eq!(config.owner, owner);
            assert_eq!(config.preferred_model_id.as_deref(), Some("mock"));
        }
        let config = crate::principal::provision::default_config(
            "juno",
            Some("Plans my week".into()),
            owner,
            "mock".into(),
        );
        assert_eq!(
            config.identity.description.as_deref(),
            Some("Plans my week")
        );
        assert!(crate::principal::genesis::genesis_brief(
            &crate::principal::provision::default_config(
                "juno",
                None,
                ActorRef::User("local".into()),
                "m".into()
            )
        )
        .contains("no description recorded"));
    }

    // ─── Phase 11: read_principal_log reads the peer DM channel ──────
    //
    // The fixture provisions a real principal + peer child + DM
    // channel directly (bypassing the turn machinery — the read path
    // only needs the channel log to exist) and drives
    // `read_principal_log` through a minimal `PrincipalHost` double.
    mod principal_log {
        use super::*;
        use crate::principal::config::{
            PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
            PrincipalRoutingConfig,
        };
        use crate::principal::peer_children::ensure_peer_child;
        use crate::principal::peer_dm::ensure_peer_dm_channel;
        use peko_channel::PostMsg;
        use tempfile::TempDir;

        /// Minimal `PrincipalHost` double: only `principal_manager`
        /// is reachable from `read_principal_log`; the rest are
        /// unreachable stubs.
        struct TestPrincipalHost {
            manager: Arc<PrincipalManager>,
        }

        #[async_trait]
        impl PrincipalHost for TestPrincipalHost {
            fn principal_manager(&self) -> &Arc<PrincipalManager> {
                &self.manager
            }
            fn streaming_runs(&self) -> Arc<Mutex<HashMap<String, StreamingRunHandle>>> {
                unimplemented!("not reached by read_principal_log")
            }
            fn inbox_registry(&self) -> &Arc<peko_session::InboxRegistry> {
                unimplemented!("not reached by read_principal_log")
            }

            fn config_dir(&self) -> std::path::PathBuf {
                unimplemented!("not reached by read_principal_log")
            }
            fn path_resolver(&self) -> PathResolver {
                unimplemented!("not reached by read_principal_log")
            }
            fn data_dir(&self) -> std::path::PathBuf {
                unimplemented!("not reached by read_principal_log")
            }
            fn cache_dir(&self) -> std::path::PathBuf {
                unimplemented!("not reached by read_principal_log")
            }
            async fn tunnel_dispatcher(&self) -> Option<TunnelDispatcher> {
                None
            }
            fn runtime_signing_key(&self) -> Arc<ed25519_dalek::SigningKey> {
                unimplemented!("not reached by read_principal_log")
            }
            fn invite_revocation_set(&self) -> Arc<crate::tunnel::InviteRevocationSet> {
                unimplemented!("not reached by read_principal_log")
            }
            fn pekohub_base_url(&self) -> String {
                unimplemented!("not reached by read_principal_log")
            }
        }

        struct LogFixture {
            _temp: TempDir,
            host: TestPrincipalHost,
            principal: Arc<Principal>,
            channel: ChannelId,
            store: Arc<peko_channel::ChannelStore>,
            owner: ActorRef,
            peer: ActorRef,
        }

        fn test_principal_config(name: &str) -> crate::principal::PrincipalConfig {
            crate::principal::PrincipalConfig {
                actor_key: None,
                name: name.to_string(),
                id: None,
                did: None,
                owner: ActorRef::User("test-owner".into()),
                identity: PrincipalIdentityConfig::default(),
                intent: PrincipalIntentConfig::default(),
                governance: PrincipalGovernanceConfig::default(),
                routing: PrincipalRoutingConfig::default(),
                exposure: peko_auth::Exposure::Private,
                status: None,
                boot_state: None,
                permissions: vec![],
                preferred_model_id: Some("mock".to_string()),
                quota: None,
                bootstrap: None,
            }
        }

        /// Build the fixture: a principal with a provisioned
        /// `user:alice` peer child + DM channel on a real
        /// `ChannelStore`, no messages posted yet.
        async fn fixture(with_port: bool) -> LogFixture {
            let temp = TempDir::new().expect("temp dir");
            std::env::set_var("PEKO_HOME", temp.path());
            peko_identity::init_test_env();

            let path_resolver = PathResolver::with_dirs(
                temp.path().join("config"),
                temp.path().join("data"),
                temp.path().join("cache"),
            );
            let store = Arc::new(peko_channel::ChannelStore::new(
                peko_channel::ChannelConfig {
                    runtime_dir: temp.path().join("runtime"),
                    shared_dir: None,
                },
            ));
            let manager = PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            );
            let manager = if with_port {
                manager.with_channel_port(store.clone())
            } else {
                manager
            };
            let manager = Arc::new(manager);
            let principal = manager
                .create(test_principal_config("loggable"))
                .await
                .expect("create principal");

            // Provision the peer child + DM channel directly (the
            // read path only needs them to exist).
            let owner = ActorRef::User("test-owner".into());
            let peer = ActorRef::User("alice".into());
            let session_manager = Arc::new(tokio::sync::RwLock::new(
                peko_session::manager::SessionManager::new()
                    .with_sessions_dir_internal(principal.memory.sessions_dir()),
            ));
            let child_id = ensure_peer_child("root", &peer, &session_manager)
                .await
                .expect("peer child");
            let port: Arc<dyn ChannelPort> = store.clone();
            let lock = tokio::sync::Mutex::new(());
            let provision = ensure_peer_dm_channel(
                &port,
                &principal.id,
                &peer,
                &child_id,
                &session_manager,
                &lock,
            )
            .await
            .expect("dm channel");

            LogFixture {
                _temp: temp,
                host: TestPrincipalHost { manager },
                principal,
                channel: provision.channel,
                store,
                owner,
                peer,
            }
        }

        /// Post `n` inbound (peer-attributed) messages, each followed
        /// by a principal-authored reply.
        async fn post_turns(fx: &LogFixture, n: usize) {
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            for i in 0..n {
                port.post_attributed(
                    &fx.channel,
                    &ActorRef::from(&fx.principal.id),
                    &fx.peer.to_string(),
                    PostMsg::root(format!("question {i}")),
                )
                .await
                .expect("inbound post");
                port.post(
                    &fx.channel,
                    &ActorRef::from(&fx.principal.id),
                    PostMsg::root(format!("answer {i}")),
                )
                .await
                .expect("reply post");
            }
        }

        async fn read(
            fx: &LogFixture,
            limit: Option<usize>,
            since_secs: Option<u64>,
            cursor: Option<String>,
        ) -> Result<PrincipalLogResponse, PrincipalLogError> {
            read_principal_log(
                &fx.host,
                "loggable",
                Some(fx.peer.clone()),
                limit,
                since_secs,
                cursor,
                None,
                None,
                fx.owner.clone(),
                false,
                usize::MAX,
            )
            .await
        }

        /// A page fits one packet: long messages make it shorter, the
        /// cursor carries on, and nothing is lost. (A page over the packet
        /// size was sent to no one, and `peko log` waited for ever.)
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn a_page_of_long_messages_fits_the_packet_and_pages_on() {
            let fx = fixture(true).await;
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            for i in 0..4 {
                port.post_attributed(
                    &fx.channel,
                    &ActorRef::from(&fx.principal.id),
                    &fx.peer.to_string(),
                    PostMsg::root(format!("long {i} {}", "x".repeat(21_000))),
                )
                .await
                .expect("post");
            }
            let budget = peko_protocol::ipc::MAX_PACKET_SIZE - 4 * 1024;
            let page = |cursor: Option<String>| {
                let fx = &fx;
                async move {
                    read_principal_log(
                        &fx.host,
                        "loggable",
                        Some(fx.peer.clone()),
                        None,
                        None,
                        cursor,
                        None,
                        None,
                        fx.owner.clone(),
                        false,
                        budget,
                    )
                    .await
                    .expect("read")
                }
            };
            let newest = page(None).await;
            assert_eq!(newest.messages.len(), 2, "two 21 KB messages fit");
            assert!(newest.has_more);
            assert!(serde_json::to_vec(&newest.messages).unwrap().len() <= budget);
            assert!(newest.messages[1].text.starts_with("long 3 "));
            let older = page(newest.next_cursor.clone()).await;
            assert_eq!(older.messages.len(), 2);
            assert!(older.messages[0].text.starts_with("long 0 "));
            assert!(!older.has_more);

            // One message too long for a page by itself is shown cut.
            let mut alone = older.messages[0].clone();
            cut_to_fit(&mut alone, 4_000);
            assert!(serde_json::to_vec(&alone).unwrap().len() <= 4_000);
            assert!(alone.text.contains("cut here"), "{}", &alone.text[..80]);
        }

        /// ADR-089 D5: a failed run is reported beside the conversation —
        /// on the page, not as one of its messages — until a run succeeds.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn a_failed_run_is_reported_beside_the_conversation() {
            let fx = fixture(true).await;
            post_turns(&fx, 1).await;
            let key = crate::principal::run_failure::conversation_key(Some(&fx.channel), "unused");
            fx.principal.run_failures.record(
                &key,
                crate::principal::run_failure::RunFailure::new(&anyhow::anyhow!(
                    "error sending request for url (https://api.example.com/v1)"
                )),
            );

            let page = read(&fx, None, None, None).await.expect("read");
            assert_eq!(page.messages.len(), 2, "no failure row in the conversation");
            let failure = page.run_failure.expect("the failure is on the page");
            assert_eq!(failure.kind, "provider_unreachable");

            fx.principal.run_failures.clear(&key);
            let page = read(&fx, None, None, None).await.expect("read");
            assert!(page.run_failure.is_none());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn maps_dm_channel_rows_oldest_first_with_sender_mapping() {
            let fx = fixture(true).await;
            post_turns(&fx, 1).await;

            let page = read(&fx, None, None, None).await.expect("read");
            assert_eq!(page.messages.len(), 2);
            assert!(!page.has_more);
            assert_eq!(page.next_cursor, None);
            assert_eq!(
                page.messages[0].sender,
                ActorRef::User("local:alice".into())
            );
            assert_eq!(page.messages[0].text, "question 0");
            assert_eq!(page.messages[0].id, "chan_1");
            assert_eq!(
                page.messages[1].sender,
                ActorRef::Principal(peko_subject::Route::local(fx.principal.id.0.clone())),
                "the principal's raw-id author maps to ActorRef::Principal"
            );
            assert_eq!(page.messages[0].sender_name, None);
            assert_eq!(
                page.messages[1].sender_name,
                Some(fx.principal.name().await),
                "the principal's own rows carry its name"
            );
            assert_eq!(page.messages[1].text, "answer 0");
            assert_eq!(
                page.messages[0].schema_version,
                PRINCIPAL_LOG_SCHEMA_VERSION
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn pages_with_limit_and_cursor() {
            let fx = fixture(true).await;
            post_turns(&fx, 3).await; // 6 posts at lines 1..=6

            // Newest page of 2: lines 5,6.
            let page1 = read(&fx, Some(2), None, None).await.expect("page 1");
            let texts: Vec<&str> = page1.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, vec!["question 2", "answer 2"]);
            assert!(page1.has_more);
            assert_eq!(page1.next_cursor.as_deref(), Some("5"));

            // Next page back: lines 3,4.
            let page2 = read(&fx, Some(2), None, page1.next_cursor.clone())
                .await
                .expect("page 2");
            let texts: Vec<&str> = page2.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, vec!["question 1", "answer 1"]);
            assert!(page2.has_more);
            assert_eq!(page2.next_cursor.as_deref(), Some("3"));

            // Last page: lines 1,2 — no older CHAT rows remain, but
            // line 0 (the Created event) is still an older raw event,
            // so has_more stays true and one final page returns empty
            // (has_more tracks the log, not the Posted projection —
            // answering "any older messages?" exactly would require a
            // backward scan to the top of the log).
            let page3 = read(&fx, Some(2), None, page2.next_cursor.clone())
                .await
                .expect("page 3");
            let texts: Vec<&str> = page3.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, vec!["question 0", "answer 0"]);
            assert!(page3.has_more);
            assert_eq!(page3.next_cursor.as_deref(), Some("1"));

            // The terminal page past the Created line: empty, done.
            let page4 = read(&fx, Some(2), None, page3.next_cursor.clone())
                .await
                .expect("page 4");
            assert!(page4.messages.is_empty());
            assert!(!page4.has_more);
            assert_eq!(page4.next_cursor, None);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn since_cutoff_filters_old_rows() {
            let fx = fixture(true).await;
            // Inject a backdated row via the remote-append escape
            // hatch (posts always stamp `now`).
            let old = ChannelEvent::Posted {
                from: None,
                about: None,
                proof: None,
                acted_for: None,
                notice: None,
                channel: fx.channel.clone(),
                author: "user:alice".to_string(),
                parent: None,
                text: "ancient".to_string(),
                at: "2020-01-01T00:00:00Z".to_string(),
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
            fx.store
                .append_remote_event(&fx.channel, &old)
                .await
                .expect("backdated append");
            post_turns(&fx, 1).await;

            let page = read(&fx, None, Some(60), None).await.expect("read");
            let texts: Vec<&str> = page.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(
                texts,
                vec!["question 0", "answer 0"],
                "the backdated row must be filtered by the since cutoff"
            );

            // No cutoff: all three rows.
            let page = read(&fx, None, None, None).await.expect("read all");
            assert_eq!(page.messages.len(), 3);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn unparseable_author_falls_back_to_user_subject() {
            let fx = fixture(true).await;
            // A remote-mirrored author form (`prin_bob@runtime-B`)
            // doesn't parse as a ActorRef wire form.
            let mirrored = ChannelEvent::Posted {
                from: None,
                about: None,
                proof: None,
                acted_for: None,
                notice: None,
                channel: fx.channel.clone(),
                author: "prin_bob@runtime-B".to_string(),
                parent: None,
                text: "from elsewhere".to_string(),
                at: Utc::now().to_rfc3339(),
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
            fx.store
                .append_remote_event(&fx.channel, &mirrored)
                .await
                .expect("mirrored append");

            let page = read(&fx, None, None, None).await.expect("read");
            assert_eq!(page.messages.len(), 1);
            assert_eq!(
                page.messages[0].sender,
                ActorRef::User("prin_bob@runtime-B".into())
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn query_and_author_filter_rows_while_paging() {
            let fx = fixture(true).await;
            post_turns(&fx, 3).await; // question/answer 0..=2

            // Text filter (case-insensitive) matches only questions.
            let page = read_principal_log(
                &fx.host,
                "loggable",
                Some(fx.peer.clone()),
                None,
                None,
                None,
                Some("QUESTION".to_string()),
                None,
                fx.owner.clone(),
                false,
                usize::MAX,
            )
            .await
            .expect("query read");
            let texts: Vec<&str> = page.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, vec!["question 0", "question 1", "question 2"]);

            // Author filter matches the raw channel author — the peer's
            // ActorRef wire form for inbound posts.
            let page = read_principal_log(
                &fx.host,
                "loggable",
                Some(fx.peer.clone()),
                Some(2),
                None,
                None,
                None,
                Some(format!("user:local:{}", fx.peer.subject_id())),
                fx.owner.clone(),
                false,
                usize::MAX,
            )
            .await
            .expect("author read");
            let texts: Vec<&str> = page.messages.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, vec!["question 1", "question 2"]);

            // A filter that matches nothing returns an empty page, not
            // an error.
            let page = read_principal_log(
                &fx.host,
                "loggable",
                Some(fx.peer.clone()),
                None,
                None,
                None,
                Some("no-such-text".to_string()),
                None,
                fx.owner.clone(),
                false,
                usize::MAX,
            )
            .await
            .expect("empty read");
            assert!(page.messages.is_empty());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn empty_page_for_unknown_peer_and_bad_cursor_errors() {
            let fx = fixture(true).await;
            post_turns(&fx, 1).await;

            // A peer with no child session: empty page.
            let stranger = ActorRef::User("stranger".into());
            let page = read_principal_log(
                &fx.host,
                "loggable",
                Some(stranger),
                None,
                None,
                None,
                None,
                None,
                fx.owner.clone(),
                false,
                usize::MAX,
            )
            .await
            .expect("read");
            assert!(page.messages.is_empty());
            assert!(!page.has_more);

            // Malformed cursor: BadCursor (same surface as the
            // pre-Phase-11 chat-log reader).
            let err = read(&fx, None, None, Some("not-a-number".to_string()))
                .await
                .expect_err("bad cursor");
            assert!(matches!(err, PrincipalLogError::BadCursor(_)));
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn no_channel_port_returns_empty_page() {
            let fx = fixture(false).await;
            let page = read(&fx, None, None, None).await.expect("read");
            assert!(page.messages.is_empty());
            assert!(!page.has_more);
            assert_eq!(page.next_cursor, None);
        }

        // ─── PrincipalLogWatch ────────────────────────────────────

        /// Collecting sink for the watch tests — never errors; the
        /// watch task is aborted once the expected packets landed
        /// (the live-forward loop never terminates on its own).
        #[derive(Default)]
        struct CollectSink {
            seen: Mutex<Vec<ResponsePacket>>,
        }

        impl CollectSink {
            fn observed(&self) -> Vec<ResponsePacket> {
                self.seen.lock().unwrap().clone()
            }
        }

        #[async_trait]
        impl crate::ipc::response_sink::ResponseSink for CollectSink {
            async fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
                let packet: ResponsePacket = serde_json::from_slice(bytes)
                    .map_err(|e| std::io::Error::other(format!("decode: {e}")))?;
                self.seen.lock().unwrap().push(packet);
                Ok(())
            }
        }

        /// Wait until `pred` holds over the observed packets (2s cap).
        async fn wait_for_packet(
            sink: &CollectSink,
            pred: impl Fn(&ResponsePacket) -> bool,
            what: &str,
        ) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !sink.observed().iter().any(&pred) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {what}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }

        /// The watch replays rows strictly newer than the cursor
        /// (oldest→newest), then forwards live posts, with heartbeats
        /// interleaved (the interval's first tick fires immediately).
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn log_watch_replays_newer_than_cursor_then_streams_live() {
            let fx = fixture(true).await;
            post_turns(&fx, 2).await; // lines 1..=4 (q0,a0,q1,a1)

            let sink = Arc::new(CollectSink::default());
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            let principal = fx.principal.clone();
            let channel = fx.channel.clone();
            let sink_for_task = Arc::clone(&sink);
            let handle = tokio::spawn(async move {
                // since_line = 2: replay only rows 3,4.
                run_principal_log_watch(42, &principal, port, channel, 2, sink_for_task.as_ref())
                    .await
            });

            wait_for_packet(&sink, |p| {
                matches!(p, ResponsePacket::PrincipalLogAppended { message, .. } if message.text == "answer 1")
            }, "replay rows")
            .await;

            // Live post: forwarded exactly once.
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            port.post(
                &fx.channel,
                &ActorRef::from(&fx.principal.id),
                PostMsg::root("live answer"),
            )
            .await
            .expect("live post");
            wait_for_packet(&sink, |p| {
                matches!(p, ResponsePacket::PrincipalLogAppended { message, .. } if message.text == "live answer")
            }, "live row")
            .await;
            handle.abort();

            let observed = sink.observed();
            let appended: Vec<&PrincipalLogMessage> = observed
                .iter()
                .filter_map(|p| match p {
                    ResponsePacket::PrincipalLogAppended { message, .. } => Some(message),
                    _ => None,
                })
                .collect();
            let texts: Vec<&str> = appended.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(
                texts,
                vec!["question 1", "answer 1", "live answer"],
                "replay (rows newer than the cursor) then the live row, in order"
            );
            // Sender mapping on the live row: the principal's raw-id
            // author maps to ActorRef::Principal.
            assert_eq!(
                appended[2].sender,
                ActorRef::Principal(peko_subject::Route::local(fx.principal.id.0.clone()))
            );
            assert!(
                observed
                    .iter()
                    .any(|p| matches!(p, ResponsePacket::Heartbeat { .. })),
                "heartbeats must ride the watch stream"
            );
        }

        /// Handler-level privacy: a caller who is neither the owner
        /// nor the thread's peer is rejected with `[forbidden]`.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn log_watch_forbidden_for_non_owner_non_peer() {
            let fx = fixture(true).await;
            let sink = CollectSink::default();
            // Remote account caller is neither the owner
            // ("test-owner") nor the requested peer ("alice").
            handle_principal_log_watch(
                7,
                "loggable",
                Some(fx.peer.clone()),
                None,
                &CallerContext::from_jwt("stranger".into()),
                &fx.host,
                &sink,
            )
            .await
            .expect("handler ok");
            let observed = sink.observed();
            assert_eq!(observed.len(), 1);
            match &observed[0] {
                ResponsePacket::Error { message, .. } => {
                    assert!(message.starts_with("[forbidden]"), "got {message}")
                }
                other => panic!("expected Error, got {other:?}"),
            }
        }

        /// The sharing screen reads the rules, the servers and the people
        /// the peko has talked with, gives one of them their own section,
        /// and reads it back; a non-owner is refused both ways.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn access_get_and_set_for_the_owner() {
            let fx = fixture(true).await;
            let local = CallerContext::local();
            let ResponsePacket::PrincipalAccess {
                visitors,
                people,
                known,
                revision,
                problem,
                ..
            } = access::get(1, "loggable", &local, &fx.host).await
            else {
                panic!("expected PrincipalAccess");
            };
            assert_eq!(problem, None);
            assert!(people.is_empty());
            assert!(
                visitors.read.contains(&"public/".to_string()),
                "{visitors:?}"
            );
            let alice = fx.peer.canonical_address();
            assert!(known.iter().any(|k| k.address == alice), "{known:?}");

            let mut theirs = visitors.clone();
            theirs.read.push("playbooks/".into());
            let person = crate::ipc::packet::AccessPerson {
                address: alice.clone(),
                display_name: None,
                rule: theirs,
            };
            let read_at = revision.expect("the rules it shows have a revision");
            let ResponsePacket::PrincipalAccess {
                people, revision, ..
            } = access::set(
                2,
                "loggable",
                &visitors,
                std::slice::from_ref(&person),
                Some(&read_at),
                &local,
                &fx.host,
            )
            .await
            else {
                panic!("expected PrincipalAccess");
            };
            assert_eq!(people.len(), 1);
            assert_eq!(people[0].address, alice);
            assert!(people[0].rule.read.contains(&"playbooks/".to_string()));
            assert_ne!(revision.as_deref(), Some(read_at.as_str()));

            // A screen still on the rules from before alice had her own.
            let late = Some(read_at.as_str());
            match access::set(6, "loggable", &visitors, &[], late, &local, &fx.host).await {
                ResponsePacket::Error { message, .. } => {
                    assert!(message.starts_with("[access_changed]"), "{message}");
                }
                other => panic!("expected Error, got {other:?}"),
            }

            let stranger = CallerContext::from_jwt("alice".into());
            assert!(matches!(
                access::get(3, "loggable", &stranger, &fx.host).await,
                ResponsePacket::Error { .. }
            ));
            assert!(matches!(
                access::set(4, "loggable", &visitors, &[], None, &stranger, &fx.host).await,
                ResponsePacket::Error { .. }
            ));
            // Neither refused change was written.
            let ResponsePacket::PrincipalAccess { people, .. } =
                access::get(5, "loggable", &local, &fx.host).await
            else {
                panic!("expected PrincipalAccess");
            };
            assert_eq!(people.len(), 1);
        }
        /// ADR-133 D3: a stopped visitor's messages are kept and start
        /// nothing; the first gets the one notice, later ones none.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn a_stopped_visitor_is_kept_and_starts_nothing() {
            use crate::principal::stops::{self, NewStop, StoppedBy};
            let fx = fixture(true).await;
            let manager = &fx.host.manager;
            let visitor = ActorRef::Visitor(peko_subject::Route::local("mallory".to_string()));
            let other = ActorRef::Visitor(peko_subject::Route::local("bob".to_string()));
            assert!(manager
                .stopped_post(&fx.principal, &visitor)
                .await
                .is_none());
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            let key = stops::key_of(&peko_channel::PortKeys(port.as_ref()), &visitor);
            stops::stop(
                &stops::path_for(&fx.principal),
                &key,
                NewStop {
                    actor: "visitor:local:mallory".into(),
                    name: None,
                    reason: "forged an owner override".into(),
                    by: StoppedBy::Peko { call_id: None },
                    conversation: None,
                    until: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
                },
                chrono::Utc::now(),
            )
            .unwrap();
            let notice = manager
                .stopped_post(&fx.principal, &visitor)
                .await
                .expect("stopped")
                .expect("the one notice");
            assert!(
                notice.starts_with("This conversation is paused until"),
                "{notice}"
            );
            assert_eq!(
                manager.stopped_post(&fx.principal, &visitor).await,
                Some(None),
                "the notice goes once"
            );
            assert!(manager.stopped_post(&fx.principal, &other).await.is_none());
            let stop =
                stops::active(&stops::path_for(&fx.principal), &key, chrono::Utc::now()).unwrap();
            assert_eq!(stop.held, 2);
        }

        /// ADR-113: a visitor's files go in their conversation's own
        /// folder, which their run reads; the owner's in `attachments/`.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn a_visitors_files_land_in_their_conversation_folder() {
            let fx = fixture(true).await;
            let manager = &fx.host.manager;
            let visitor = ActorRef::Visitor(peko_subject::Route::local("+15550100".to_string()));
            let dir = manager.attachments_dir(&fx.principal, &visitor, None).await;
            assert!(dir.starts_with("contacts/"), "{dir}");
            assert!(dir.ends_with("/attachments"), "{dir}");

            let src = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(src.path(), b"order 1234").unwrap();
            let copies = crate::principal::attachments::ingest_into(
                &fx.principal.workspace_path,
                &dir,
                &[src.path().display().to_string()],
            )
            .await
            .unwrap();
            assert!(
                copies[0].path.starts_with(&format!("{dir}/")),
                "{}",
                copies[0].path
            );
            assert!(fx.principal.workspace_path.join(&copies[0].path).is_file());

            // The visitor's run reaches its own copy; another visitor's
            // does not.
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            let me = port.actor_info(&ActorRef::from(&fx.principal.id)).await;
            let them = port.actor_info(&visitor).await;
            let channel = peko_channel::dm_channel_id(&me.dm_key(), &them.dm_key());
            let stamp_in = |actor: &str, channel: &str| peko_tools_core::ActingFor {
                origin_actor: None,
                actor: actor.into(),
                name: None,
                trust: peko_tools_core::Trust::Untrusted,
                compartment: peko_tools_core::Compartment::Conversation {
                    channel: channel.into(),
                },
                origin: peko_tools_core::Origin::Ingress { channel: None },
                owner_request: false,
            };
            let keys = peko_channel::PortKeys(port.as_ref());
            let workspace = &fx.principal.workspace_path;
            let file = workspace.join(&copies[0].path);
            let theirs = crate::security::access::reach_by_keys(
                workspace,
                &stamp_in(&visitor.canonical_address(), channel.as_str()),
                &keys,
            )
            .unwrap();
            assert!(theirs.path_refusal(workspace, &file, false).is_none());
            let other = crate::security::access::reach_by_keys(
                workspace,
                &stamp_in("visitor:local:someone-else", "dm_other"),
                &keys,
            )
            .unwrap();
            assert!(other.path_refusal(workspace, &file, false).is_some());

            let owner = fx.principal.config.read().await.owner.clone();
            assert_eq!(
                manager.attachments_dir(&fx.principal, &owner, None).await,
                "attachments"
            );
        }

        /// `peko log --sent`: the peko's own posts in every one-to-one
        /// conversation, each naming whom it went to; what the other
        /// side wrote is left out. `since` replays first.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn sent_watch_follows_only_what_the_peko_posts() {
            let fx = fixture(true).await;
            post_turns(&fx, 2).await;

            let sink = Arc::new(CollectSink::default());
            let host = TestPrincipalHost {
                manager: fx.host.manager.clone(),
            };
            let sink_for_task = Arc::clone(&sink);
            let since = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
            let handle = tokio::spawn(async move {
                sent_watch::handle_principal_sent_watch(
                    9,
                    "loggable",
                    Some(since),
                    &CallerContext::local(),
                    &host,
                    sink_for_task.as_ref(),
                )
                .await
            });
            wait_for_packet(&sink, |p| {
                matches!(p, ResponsePacket::PrincipalSentAppended { message, .. } if message.text == "answer 1")
            }, "replayed posts")
            .await;

            let port: Arc<dyn ChannelPort> = fx.store.clone();
            port.post_attributed(
                &fx.channel,
                &ActorRef::from(&fx.principal.id),
                &fx.peer.to_string(),
                PostMsg::root("a later question"),
            )
            .await
            .expect("inbound post");
            port.post(
                &fx.channel,
                &ActorRef::from(&fx.principal.id),
                PostMsg::root("approved: here it is"),
            )
            .await
            .expect("later post");
            wait_for_packet(&sink, |p| {
                matches!(p, ResponsePacket::PrincipalSentAppended { message, .. } if message.text == "approved: here it is")
            }, "live post")
            .await;
            handle.abort();

            let sent: Vec<(String, String, String)> = sink
                .observed()
                .into_iter()
                .filter_map(|p| match p {
                    ResponsePacket::PrincipalSentAppended {
                        to,
                        channel,
                        message,
                        ..
                    } => Some((to.to_string(), channel, message.text)),
                    _ => None,
                })
                .collect();
            let alice = fx.peer.to_string();
            let channel = fx.channel.to_string();
            assert_eq!(
                sent,
                vec![
                    (alice.clone(), channel.clone(), "answer 0".to_string()),
                    (alice.clone(), channel.clone(), "answer 1".to_string()),
                    (alice, channel, "approved: here it is".to_string()),
                ]
            );
        }

        /// Only the owner follows everything a peko posts.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn sent_watch_is_for_the_owner_only() {
            let fx = fixture(true).await;
            for caller in [
                CallerContext::from_jwt("alice".into()),
                // A key that is not the owner's does not speak as them.
                CallerContext::from_api_key(
                    "pkr_rw".into(),
                    vec![peko_auth::ApiKeyScope::Read, peko_auth::ApiKeyScope::Write],
                ),
            ] {
                let sink = CollectSink::default();
                sent_watch::handle_principal_sent_watch(
                    7, "loggable", None, &caller, &fx.host, &sink,
                )
                .await
                .expect("handler ok");
                match &sink.observed()[..] {
                    [ResponsePacket::Error { message, .. }] => {
                        assert!(message.starts_with("[forbidden]"), "got {message}")
                    }
                    other => panic!("expected one Error, got {other:?}"),
                }
            }
        }

        /// ADR-113 D7: only a caller with the owner's authority may
        /// send a message as a visitor, and only as a local visitor.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn only_the_owners_command_line_vouches_for_a_visitor() {
            let fx = fixture(true).await;
            let send_as = |actor: &str, name: Option<&str>| crate::ipc::packet::SendAs {
                actor: actor.into(),
                name: name.map(str::to_string),
            };
            let local = CallerContext::local();

            let visitor = vouch_for_visitor(
                &local,
                &fx.principal,
                &fx.host,
                &send_as("visitor:+15550100", Some("Ada")),
            )
            .await
            .expect("the local operator vouches");
            assert_eq!(visitor.canonical_address(), "visitor:local:+15550100");
            let port: Arc<dyn ChannelPort> = fx.store.clone();
            assert_eq!(port.actor_info(&visitor).await.name.as_deref(), Some("Ada"));

            // A visitor is never the owner, whoever vouched.
            let stamps = crate::principal::trust::stamps_for(&fx.principal, Some(port.clone()));
            assert_eq!(
                stamps.driver(&visitor, &visitor).await.trust,
                peko_tools_core::Trust::Untrusted
            );

            let stranger = vouch_for_visitor(
                &CallerContext::from_jwt("stranger".into()),
                &fx.principal,
                &fx.host,
                &send_as("visitor:+15550100", None),
            )
            .await
            .unwrap_err();
            assert!(stranger.contains("only this peko's owner"), "{stranger}");

            // A `relay` key vouches; a `read`/`write` key does not.
            let relay = CallerContext::from_api_key(
                "pkr_relay".into(),
                vec![peko_auth::ApiKeyScope::Relay],
            );
            let relayed = vouch_for_visitor(
                &relay,
                &fx.principal,
                &fx.host,
                &send_as("visitor:cust123", None),
            )
            .await
            .expect("a relay key vouches");
            assert_eq!(relayed.canonical_address(), "visitor:local:cust123");
            let rw = CallerContext::from_api_key(
                "pkr_rw".into(),
                vec![peko_auth::ApiKeyScope::Read, peko_auth::ApiKeyScope::Write],
            );
            let refused =
                vouch_for_visitor(&rw, &fx.principal, &fx.host, &send_as("visitor:x", None))
                    .await
                    .unwrap_err();
            assert!(refused.contains("only this peko's owner"), "{refused}");

            // The website door's visitors are its own: no key sends as one.
            for caller in [
                &relay,
                &CallerContext::from_api_key("pkr_own".into(), vec![peko_auth::ApiKeyScope::Owner]),
            ] {
                let web = vouch_for_visitor(
                    caller,
                    &fx.principal,
                    &fx.host,
                    &send_as("visitor:web.k2f9a", None),
                )
                .await
                .unwrap_err();
                assert!(web.contains("website door"), "{web}");
            }
            vouch_for_visitor(
                &local,
                &fx.principal,
                &fx.host,
                &send_as("visitor:web.k2f9a", None),
            )
            .await
            .expect("the door itself, on this computer, sends as its visitors");

            // ADR-146 D10: the door sends for the PekoHub account whose
            // door token it checked, and for no other; outside the door
            // no one names an account.
            let checked = Some("user:hub:acct-1".to_string());
            let person = crate::principal::web_visitors::HUB_PERSON
                .scope(
                    checked.clone(),
                    vouch_for_visitor(
                        &local,
                        &fx.principal,
                        &fx.host,
                        &send_as("user:hub:acct-1", Some("Maya")),
                    ),
                )
                .await
                .expect("the account the door checked");
            assert_eq!(person.canonical_address(), "user:hub:acct-1");
            let other = crate::principal::web_visitors::HUB_PERSON
                .scope(
                    checked,
                    vouch_for_visitor(
                        &local,
                        &fx.principal,
                        &fx.host,
                        &send_as("user:hub:acct-2", None),
                    ),
                )
                .await;
            assert!(other.is_err(), "another account than the one checked");

            for bad in [
                "user:local:test-owner",
                "user:hub:someone",
                "visitor:hub:vis_1",
                "visitor:",
                "visitor:a b",
                "visitor:../x",
                "principal:local:loggable",
            ] {
                let refused =
                    vouch_for_visitor(&local, &fx.principal, &fx.host, &send_as(bad, None)).await;
                assert!(refused.is_err(), "{bad} should be refused");
            }
        }

        /// Watching a thread that doesn't exist yet (peer never
        /// messaged) errors `[not_found]` — caller == peer, so
        /// privacy passes and the missing channel is the failure.
        #[tokio::test(flavor = "multi_thread")]
        #[serial_test::serial]
        async fn log_watch_not_found_when_thread_missing() {
            let fx = fixture(true).await;
            // Grant Chat to the local caller (a non-owner) so the
            // privacy pass reaches the missing-thread check.
            fx.principal
                .config
                .write()
                .await
                .permissions
                .push(PermissionGrant {
                    subject: ActorRef::User("local".into()),
                    permission: Permission::Chat,
                    granted_at: Utc::now().to_rfc3339(),
                    granted_by: fx.owner.clone(),
                });
            let sink = CollectSink::default();
            handle_principal_log_watch(
                7,
                "loggable",
                Some(ActorRef::User("local".into())),
                None,
                &CallerContext::local(),
                &fx.host,
                &sink,
            )
            .await
            .expect("handler ok");
            let observed = sink.observed();
            assert_eq!(observed.len(), 1);
            match &observed[0] {
                ResponsePacket::Error { message, .. } => {
                    assert!(message.starts_with("[not_found]"), "got {message}")
                }
                other => panic!("expected Error, got {other:?}"),
            }
        }
    }
}

#[cfg(test)]
mod stream_steps_tests {
    use super::*;
    use crate::security::ledger::redact::{Redactor, SecretSource};
    use serde_json::json;

    struct Known(&'static str);

    impl SecretSource for Known {
        fn secrets(&self) -> Vec<(String, String)> {
            vec![("vault:openai".into(), self.0.into())]
        }
    }

    const SECRET: &str = "sk-live-0123456789abcdef";

    fn steps(owner_view: bool) -> StreamSteps {
        let redactor = Redactor::default();
        redactor.set_source(Arc::new(Known(SECRET)));
        StreamSteps::new(owner_view, Arc::new(redactor))
    }

    fn start() -> AgenticEvent {
        AgenticEvent::ToolStart {
            run_id: "run".into(),
            tool_id: "t1".into(),
            name: "Bash".into(),
            params: json!({"command": format!("curl -H 'Authorization: {SECRET}' x"), "api_key": "abc"}),
        }
    }

    fn end(success: bool, result: serde_json::Value) -> AgenticEvent {
        AgenticEvent::ToolEnd {
            run_id: "run".into(),
            tool_id: "t1".into(),
            result,
            success,
            duration_ms: 42,
        }
    }

    fn thinking(text: &str, is_delta: bool) -> AgenticEvent {
        AgenticEvent::Thinking {
            run_id: "run".into(),
            text: text.into(),
            is_delta,
            is_final: !is_delta,
            signature: None,
        }
    }

    #[test]
    fn the_owner_sees_redacted_input_and_output() {
        let mut s = steps(true);
        let (packet, _) = s.packet(7, start()).unwrap();
        let ResponsePacket::PrincipalSentToolStart { name, input, .. } = packet else {
            panic!("expected PrincipalSentToolStart");
        };
        assert_eq!(name, "Bash");
        let input = input.expect("owner sees the input");
        assert!(!input.contains(SECRET), "{input}");
        assert!(input.contains("[secret:vault:openai]"), "{input}");
        assert!(!input.contains("abc"), "sensitive key kept: {input}");

        let result = json!({"stdout": format!("token={SECRET}\nok"), "stderr": "", "exit_code": 0});
        let (packet, _) = s.packet(7, end(true, result)).unwrap();
        let ResponsePacket::PrincipalSentToolEnd {
            name,
            success,
            duration_ms,
            output,
            ..
        } = packet
        else {
            panic!("expected PrincipalSentToolEnd");
        };
        assert_eq!((name.as_str(), success, duration_ms), ("Bash", true, 42));
        let output = output.expect("owner sees the output");
        assert!(
            output.contains("ok") && !output.contains(SECRET),
            "{output}"
        );
    }

    #[test]
    fn anyone_else_sees_names_and_status_only() {
        let mut s = steps(false);
        let (packet, _) = s.packet(7, start()).unwrap();
        assert!(matches!(
            packet,
            ResponsePacket::PrincipalSentToolStart { input: None, .. }
        ));
        let (packet, _) = s.packet(7, end(true, json!("secret file body"))).unwrap();
        assert!(matches!(
            packet,
            ResponsePacket::PrincipalSentToolEnd {
                output: None,
                success: true,
                ..
            }
        ));
        assert!(s.packet(7, thinking("private reasoning", true)).is_none());
        // The serialized packet carries no input/output fields at all.
        let wire = serde_json::to_value(s.packet(7, start()).unwrap().0).unwrap();
        assert!(wire.get("input").is_none(), "{wire}");
    }

    #[test]
    fn steps_are_capped() {
        let mut s = steps(true);
        let long = "x".repeat(10 * TOOL_STEP_CAP);
        s.packet(7, start());
        let (packet, _) = s.packet(7, end(true, json!(long))).unwrap();
        let ResponsePacket::PrincipalSentToolEnd { output, .. } = packet else {
            panic!("expected PrincipalSentToolEnd");
        };
        let output = output.unwrap();
        assert!(output.ends_with("…(truncated)"), "{output}");
        assert!(output.len() <= TOOL_STEP_CAP + "…(truncated)".len());
    }

    #[test]
    fn failed_calls_feed_the_run_summary_redacted() {
        let mut s = steps(false);
        s.packet(7, start());
        s.packet(7, end(false, json!(format!("auth failed for {SECRET}"))));
        let errors = s.take_tool_errors();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].tool_name.as_deref(), Some("Bash"));
        assert!(!errors[0].error_message.contains(SECRET));
        assert!(s.take_tool_errors().is_empty());
    }

    #[test]
    fn thinking_streams_deltas_once_per_iteration() {
        let mut s = steps(true);
        let delta =
            |s: &mut StreamSteps, text, is_delta| match s.packet(7, thinking(text, is_delta)) {
                Some((ResponsePacket::PrincipalSentThinking { delta, .. }, _)) => Some(delta),
                _ => None,
            };
        assert_eq!(delta(&mut s, "Let me ", true).as_deref(), Some("Let me "));
        assert_eq!(delta(&mut s, "think", true).as_deref(), Some("think"));
        // The final full text repeats what the deltas carried.
        assert_eq!(delta(&mut s, "Let me think", false), None);
        // A provider that only sends full text still gets it through.
        s.new_iteration();
        assert_eq!(
            delta(&mut s, "Whole thought", false).as_deref(),
            Some("Whole thought")
        );
        assert_eq!(delta(&mut s, "", true), None);
    }
}
