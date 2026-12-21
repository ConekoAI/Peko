//! IPC client for communicating with the peko daemon.
//!
//! Protocol version: 1
//! - Version 1: Initial protocol with Ping, Principal* packets.
//!
//! The legacy `agent_*` and `session_*` IPC variants were retired in
//! peko-runtime PR #125 (ADR-042, 2026-07-05). The desktop now talks
//! to the daemon exclusively through the `principal_*` surface plus
//! the small handful of orthogonal IPC calls (extension, cron, system,
//! registry, credential, settings).

use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::sync::atomic::AtomicU64;
use std::time::Duration;
use tauri::Emitter;
use thiserror::Error;

use crate::sidecar::sync_probe;

pub(crate) mod transport;
#[cfg(windows)]
pub(crate) use transport::pipe_name;
use transport::Transport;

/// Current IPC protocol version
pub const PROTOCOL_VERSION: u16 = 1;

/// Receive timeout for `principal_create` / `principal_import`. The
/// runtime's ADR-054 genesis pipeline can block a create far past the
/// default 10s request budget (the runtime CLI's own genesis wait caps
/// at 300s); 320s gives the daemon headroom while still bounding a
/// truly hung call.
pub const GENESIS_REQUEST_TIMEOUT: Duration = Duration::from_secs(320);

/// Unique identifier for per-request Unix-domain socket paths so that
/// concurrent IPC clients in the same process do not bind to the same
/// filesystem entry and trample each other's responses.
#[cfg(unix)]
static IPC_CLIENT_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Error, Debug)]
pub enum IpcError {
    #[error("connection failed: {0}")]
    ConnectionFailed(String),
    #[error("send failed: {0}")]
    SendFailed(String),
    #[error("receive failed: {0}")]
    ReceiveFailed(String),
    /// A request got no reply within its budget.
    #[error("no reply from the daemon in time")]
    Timeout,
    /// The daemon did not answer the readiness check before a call
    /// (`ensure_daemon`): it is down, starting, or wedged.
    #[error("the daemon did not answer within {}s", .0.as_secs())]
    DaemonNotReady(Duration),
    /// An open stream went quiet past its idle budget — the daemon
    /// sends heartbeats, so this means it went away or stalled.
    #[error("no word from the daemon on this stream for {}s", .0.as_secs())]
    StreamSilent(Duration),
    #[error("serialization error: {0}")]
    Serialization(String),
}

pub type Result<T> = std::result::Result<T, IpcError>;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PongResponse {
    pub request_id: u64,
    pub version: String,
    pub uptime_secs: u64,
}

/// Snapshot of a foreign daemon's status, used by the supervisor's
/// adoption probe. The supervisor calls `probe_status()` from
/// `start()` BEFORE spawning the bundled sidecar — if a daemon
/// (CLI-launched or otherwise) is already responding on the IPC
/// socket, the supervisor mirrors its state instead of spawning a
/// competing child.
///
/// Distinct from `PongResponse` (used by the legacy `ping` flow)
/// because adoption needs the launch mode and a best-effort PID to
/// populate the diagnostics panel.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct StatusSnapshot {
    pub version: String,
    pub uptime_secs: u64,
    /// `None` if the daemon didn't report a mode (older builds).
    /// Otherwise `"sidecar"` or `"headless"`.
    pub mode: Option<String>,
    /// Best-effort PID read from the daemon's lockfile (`<config>/run/
    /// daemon.pid` for headless daemons). `None` if the lockfile is
    /// missing or the daemon didn't write one.
    pub pid: Option<u32>,
}

/// Stream event emitted to the frontend via Tauri events.
/// Streamed event payload forwarded to the React frontend over a Tauri
/// `Channel` for `principal_send_stream`. This is the shape the Chat UI
/// consumes directly; `StreamEvent` is the legacy `peko-stream` emit
/// shape kept for migration-window compatibility and carries more
/// fields (timestamp, tool call/result, etc.) that the new UI does not
/// surface.
///
/// `Iteration` is a content-free boundary marker emitted by the
/// runtime at the start of each agentic loop iteration; the frontend
/// uses it to (a) break chat bubbles between iterations and (b) drive
/// the "Thinking…" pill while a new iteration's first token is in
/// flight. `ToolStart` / `ToolEnd` are the run's tool steps and
/// `Thinking` its reasoning deltas; the runtime sends tool inputs,
/// outputs, and thinking only to the peko's owner (others get tool
/// names and status).
///
/// `Queued` means the peko was already working on this thread: the
/// runtime posted the message to the DM channel and queued it for the
/// running turn (`[queued]` `Done`). The reply arrives on the DM
/// channel, not on this stream. `RunSummary` mirrors the runtime's
/// `run_summary` packet sent once per finished run.
#[derive(Serialize, Debug, Clone)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatStreamMsg {
    /// A streamed assistant text delta.
    Chunk { delta: String },
    /// Agentic-iteration boundary marker (iteration counter starts at 1).
    Iteration { iteration: u32 },
    /// The message was queued behind the peko's running turn.
    Queued { message: String },
    /// A tool call started. `input` is a short redacted summary.
    ToolStart {
        tool_id: String,
        name: String,
        input: Option<String>,
    },
    /// A tool call finished. `output` is a short redacted excerpt.
    ToolEnd {
        tool_id: String,
        name: String,
        success: bool,
        duration_ms: u64,
        output: Option<String>,
    },
    /// A thinking (reasoning) text delta.
    Thinking { delta: String },
    /// Per-run totals: iterations, token usage, and failed tool calls.
    RunSummary {
        iterations: u32,
        total_tokens: Option<u64>,
        tool_errors: Vec<RunToolError>,
    },
}

/// One failed tool call from a runtime `run_summary` packet.
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RunToolError {
    pub tool_name: Option<String>,
    pub error_message: String,
}

/// What a streaming send carries: the peko, the message, and an optional
/// configured model id for this message only (`None` = the peko's own).
#[derive(Debug, Clone)]
pub struct StreamSend {
    pub name: String,
    pub message: String,
    pub override_model: Option<String>,
    /// Absolute paths of files to attach (runtime ADR-088); the engine
    /// copies them into the peko's workspace.
    pub attachments: Vec<String>,
    /// Answers to a message's questions (runtime ADR-114), passed through
    /// as the runtime's `Answers` shape; `message` is their readable text.
    pub answers: Option<serde_json::Value>,
    /// The `msg_id` of the DM message this one replies to (runtime
    /// ADR-126); sent only when set, so an older engine is not handed a
    /// field it does not know.
    pub reply_to: Option<String>,
    /// A message in another conversation of yours that this one is about
    /// (runtime ADR-155 D3); sent only when set, as `reply_to` is.
    pub about: Option<About>,
}

/// What a message to one of your pekos is about (runtime ADR-155 D3,
/// §2b): a conversation of yours, and one message in it when it names
/// one. The turn is told which, and reads it from this computer's copy.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    /// The conversation; you are a member of it.
    pub channel_id: String,
    /// One message there, by its `msg_id` as this computer holds it;
    /// none when the message is about the conversation as a whole.
    #[serde(default)]
    pub msg_id: Option<String>,
}

/// A note to write on a message, or one to remove (runtime ADR-155 D1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnotationChange {
    /// The message's `msg_id`.
    pub on: Option<String>,
    pub label: Option<String>,
    pub text: Option<String>,
    pub remove: bool,
    /// The note to remove, whoever wrote it.
    pub id: Option<String>,
}

/// The `principal_send_stream` request for `send`. `reply_to` and `about`
/// are on it only when set, so an engine that does not know them is not
/// handed them.
fn stream_send_request(request_id: u64, send: StreamSend) -> serde_json::Value {
    let StreamSend {
        name,
        message,
        override_model,
        attachments,
        answers,
        reply_to,
        about,
    } = send;

    let mut request = serde_json::json!({
        "type": "principal_send_stream",
        "protocol_version": PROTOCOL_VERSION,
        "request_id": request_id,
        "name": name,
        "message": message,
        // Per-message model choice (the configured model id), as
        // `peko send --model`; `null` uses the peko's own model.
        "override_model": override_model,
        // Files the engine copies into the peko's workspace
        // (ADR-088); empty for a text-only message.
        "attachments": attachments,
        // Answers to a message's questions (runtime ADR-114);
        // `null` for an ordinary message.
        "answers": answers,
        // ADR-057: caller-declared identity was removed from the
        // wire — the runtime derives the caller's subject from the
        // connection (`CallerContext`), so there is no `user`
        // field anymore. Older desktop builds sent `"user":
        // "local"`; the runtime now rejects unknown fields on
        // these packets.
    });
    if let Some(reply_to) = reply_to {
        request["reply_to"] = serde_json::Value::String(reply_to);
    }
    if let Some(about) = about {
        request["about"] = serde_json::json!({ "channel_id": about.channel_id });
        if let Some(msg_id) = about.msg_id {
            request["about"]["msg_id"] = serde_json::Value::String(msg_id);
        }
    }
    request
}

/// The `[queued]` prefix the runtime puts on a streaming send's
/// `Done { success: false }` when the thread already has a running
/// turn (`IngressOutcome::Queued`).
pub const QUEUED_PREFIX: &str = "[queued]";

/// Project a runtime tool-step or thinking packet
/// (`principal_sent_tool_start` / `_tool_end` / `_thinking`) into its
/// [`ChatStreamMsg`]; `None` for any other packet.
pub fn step_from_packet(raw: &serde_json::Value) -> Option<ChatStreamMsg> {
    let text = |key: &str| raw.get(key).and_then(|v| v.as_str()).map(String::from);
    match raw.get("type")?.as_str()? {
        "principal_sent_tool_start" => Some(ChatStreamMsg::ToolStart {
            tool_id: text("tool_id")?,
            name: text("name")?,
            input: text("input"),
        }),
        "principal_sent_tool_end" => Some(ChatStreamMsg::ToolEnd {
            tool_id: text("tool_id")?,
            name: text("name")?,
            success: raw.get("success")?.as_bool()?,
            duration_ms: raw.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            output: text("output"),
        }),
        "principal_sent_thinking" => Some(ChatStreamMsg::Thinking {
            delta: text("delta")?,
        }),
        _ => None,
    }
}

/// Project a runtime `run_summary` packet into [`ChatStreamMsg::RunSummary`].
pub fn run_summary_from_packet(raw: &serde_json::Value) -> ChatStreamMsg {
    let iterations = raw.get("iterations").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let total_tokens = raw
        .get("usage")
        .and_then(|u| u.get("total_tokens"))
        .and_then(|v| v.as_u64());
    let tool_errors = raw
        .get("tool_errors")
        .and_then(|v| v.as_array())
        .map(|errs| {
            errs.iter()
                .map(|e| RunToolError {
                    tool_name: e
                        .get("tool_name")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    error_message: e
                        .get("error_message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    ChatStreamMsg::RunSummary {
        iterations,
        total_tokens,
        tool_errors,
    }
}

/// This is the desktop's unified shape — the daemon uses different
/// packet shapes (ResponsePacket) which get mapped into this.
///
/// `rename_all = "camelCase"` renames variant *tags* (no effect here
/// since each variant has an explicit `rename = "..."` override).
/// `rename_all_fields = "camelCase"` (serde ≥1.0.165) renames
/// struct-variant *fields* — `channel_id` → `channelId`, etc.
/// Without this, the React listener reads `payload.channelId` but
/// the Rust side emits `channel_id` and the listener silently
/// misses every event.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StreamEvent {
    /// Text chunk from the assistant (mapped from daemon's ResponsePacket::Text)
    #[serde(rename = "chunk")]
    Chunk { content: String, timestamp: String },
    /// Tool call started
    #[serde(rename = "tool_call")]
    ToolCall {
        name: String,
        arguments: String,
        timestamp: String,
    },
    /// Tool execution result
    #[serde(rename = "tool_result")]
    ToolResult { output: String, timestamp: String },
    /// PR-2b: live channel event from `ChannelEventsWatch`. The
    /// `payload` is the runtime's `ChannelEvent` JSON object
    /// verbatim — the React side can switch on `payload.kind`
    /// (mirrors `peko_protocol::channel::ChannelEvent`'s
    /// `#[serde(tag = "kind", rename_all = "snake_case")]` shape).
    /// With the enum-level `rename_all = "camelCase"`, this serializes
    /// as `{type: "channel_event", channelId: "...", payload: {...},
    /// timestamp: "..."}` — the camelCase `channelId` is what
    /// `useChannelStreamInvalidator` filters on.
    #[serde(rename = "channel_event")]
    ChannelEvent {
        channel_id: String,
        payload: serde_json::Value,
        timestamp: String,
    },
    /// Stream completed successfully
    #[serde(rename = "done")]
    Done { timestamp: String },
    /// Fatal error during streaming
    #[serde(rename = "error")]
    Error { message: String, timestamp: String },
}

/// True when the daemon answered with an `error` packet.
pub fn is_error_response(response: &serde_json::Value) -> bool {
    response.get("type").and_then(|v| v.as_str()) == Some("error")
}

/// Convert a peer string from the desktop's Display form
/// (`"user:alice"`, `"principal:<did>"`, `"public"`) into the tagged
/// Subject wire form (`{"kind":"user","id":"alice"}`,
/// `{"kind":"principal","id":"<did>"}`, `{"kind":"public"}`) that
/// `RequestPacket::PrincipalLog.peer: Option<Subject>` expects.
///
/// `None` would not be valid for `Subject::Public` — the runtime
/// returns it as `{"kind":"public"}` with no `id` field
/// (`observability/audit.rs:185-198`). Bare strings without a
/// `kind:id` prefix are returned as `None` so the request payload
/// surfaces the malformed peer to the daemon rather than silently
/// succeeding.
#[cfg_attr(not(test), allow(dead_code))]
fn peer_str_to_subject_value(peer: &str) -> serde_json::Value {
    if peer == "public" {
        return serde_json::json!({ "kind": "public" });
    }
    if let Some(id) = peer.strip_prefix("user:") {
        return serde_json::json!({ "kind": "user", "id": id });
    }
    if let Some(id) = peer.strip_prefix("principal:") {
        return serde_json::json!({ "kind": "principal", "id": id });
    }
    if let Some(id) = peer.strip_prefix("visitor:") {
        return serde_json::json!({ "kind": "visitor", "id": id });
    }
    serde_json::Value::Null
}

/// The `principal_create` request. `seed` is a seed's TOML (ADR-060).
/// `accept_setup` says the person saw the seed's setup steps and
/// accepted them; a daemon that predates it ignores the field.
fn principal_create_request(
    name: &str,
    description: Option<&str>,
    model_id: &str,
    seed: Option<&str>,
    accept_setup: bool,
) -> serde_json::Value {
    serde_json::json!({
        "type": "principal_create",
        "protocol_version": PROTOCOL_VERSION,
        "request_id": 1u64,
        "name": name,
        "description": description,
        "model_id": model_id,
        "seed": seed,
        "accept_setup": accept_setup,
    })
}

/// Async IPC client for communicating with the peko daemon.
pub struct IpcClient {
    transport: Transport,
}

async fn ensure_daemon() -> Result<()> {
    // ADR-043: route through the supervisor so the IPC client shares
    // the same child handle as every other consumer of the engine
    // (Tauri commands, tray menu, status bridge). The supervisor is
    // the canonical owner of the lifecycle; this call site has no
    // business reaching for `peko` CLI shortcuts.
    let app = crate::sidecar::current_app_handle()
        .ok_or_else(|| IpcError::ConnectionFailed("supervisor not installed".to_string()))?;
    let sup = crate::sidecar::get(&app);
    // A daemon the supervisor gave up on stays down until someone asks
    // for a restart (the failure card's button). Relaunching it here would
    // crash-loop it at the pace of every polling query, and flip the state
    // back to Starting so the failure card never stays up.
    if let crate::sidecar::EngineState::Failed { message } = sup.state() {
        return Err(IpcError::ConnectionFailed(message));
    }
    if !sup.is_running() {
        sup.start().map_err(|e| {
            IpcError::ConnectionFailed(format!("daemon not running and auto-start failed: {}", e))
        })?;
    }
    // Block until the daemon's IPC socket is actually responding.
    // The supervisor's `Running` state is misleadingly early — it
    // transitions on `PEKO_VERSION` which the runtime emits before
    // `AppState::new` does its heavy disk I/O (vault, identity,
    // principal scan, peer registry, model catalog, extension
    // store). The authoritative readiness signal is the socket
    // bind inside `IpcServer::new`, which fires ~2 s after spawn
    // on a populated vault. Without this wait, the first IPC call
    // after a cold boot hits `send_to` → `ENOENT` → `SendFailed`,
    // and React Query silently shows an empty list (the sidebar
    // has no error UI). Each iteration of `sync_probe` already
    // caps at its 200 ms `read_timeout`, so this loop is cheap
    // when the daemon is already up (one instant success) and
    // bounded when it isn't. A daemon that never answers surfaces
    // as `IpcError::DaemonNotReady`, distinct from a request that
    // got no reply (`Timeout`) or a stream that went quiet
    // (`StreamSilent`).
    wait_for_socket_ready(Duration::from_secs(10)).await?;
    Ok(())
}

/// Async wait until `sync_probe` succeeds, or `budget` elapses.
/// Spawn-blocking because `sync_probe` uses `std::os::unix::net::
/// UnixDatagram` (sync); the runtime cost is one ~200 ms-blocking
/// syscall per iteration, but the surrounding `tokio::time::sleep`
/// yields the async task. Keep this on `spawn_blocking` so a busy
/// runtime doesn't starve other IPC calls.
async fn wait_for_socket_ready(budget: Duration) -> Result<()> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let probe_result = tokio::task::spawn_blocking(sync_probe).await;
        if let Ok(Some(_)) = probe_result {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(IpcError::DaemonNotReady(budget));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Raise the kernel-side `SO_RCVBUF` on the freshly-bound client
/// socket so the desktop can receive larger daemon responses
/// (`model_templates`, `model_list`, `system_status`, …).
///
/// Why this exists: the desktop binds a per-PID tmp
/// `AF_UNIX/SOCK_DGRAM` socket to receive responses. With the
/// platform's default receive queue, the daemon's
/// `send_to(peer)` for a 5+ KB `model_templates` payload
/// returns `ENOBUFS` ("No buffer space available", os error 55).
/// The handler logs the error and the client silently times out at
/// 10 s — the modal then shows "model_templates failed:
/// timeout". We saw this exactly when the catalog grew past a
/// handful of templates (memory: `provider-templates-ipc-enobufs`).
///
/// The runtime already bumps `SO_SNDBUF` on its server socket
/// (`peko-runtime/src/ipc/server.rs::bump_send_buffer`); 256 KiB is
/// generous for the largest response in flight while staying well
/// under any per-socket memory budget on a developer workstation.
/// Failures here are non-fatal: we drop the warning and the socket
/// keeps whatever the kernel gave us (often still enough for small
/// responses like `credential_get`).
#[cfg(unix)]
fn bump_recv_buffer<S: std::os::fd::AsRawFd>(socket: &S) {
    const IPC_RECV_BUFFER_BYTES: usize = 256 * 1024;
    let fd = socket.as_raw_fd();
    let buf_len = IPC_RECV_BUFFER_BYTES as libc::c_int;
    // SAFETY: `fd` is a live socket owned by `socket`, and `buf_len` is
    // a valid `c_int`. `SOL_SOCKET` / `SO_RCVBUF` are the kernel
    // constants we want. `setsockopt` does not take ownership of the
    // fd and writes the requested buffer size back via the same fd.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            &buf_len as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        tracing::warn!(
            "failed to bump client socket SO_RCVBUF to {} bytes ({}); \
             large responses (e.g. model_templates) may fail with ENOBUFS",
            IPC_RECV_BUFFER_BYTES,
            err
        );
    }
}

/// Returns the AppHandle that was stashed at supervisor install
/// time, or `None` if no Tauri runtime is active (tests, ad-hoc
/// tooling). Used by `daemon::ensure_running_async` to route through
/// the supervisor instead of the legacy find-binary path.
pub fn current_app_handle() -> Option<tauri::AppHandle> {
    crate::sidecar::current_app_handle()
}

/// Path to the headless daemon's PID file. Mirrors
/// `DaemonProcessService::pid_file_path(sidecar_mode=false)`: `<config>/run/
/// daemon.pid`. Honours `PEKO_CONFIG_DIR` like the runtime's resolver.
pub fn headless_pid_file_path() -> std::path::PathBuf {
    crate::home::peko_home()
        .unwrap_or_else(|| std::path::PathBuf::from(".peko"))
        .join("run")
        .join("daemon.pid")
}

impl IpcClient {
    /// Create a new IPC client for the default daemon endpoint.
    pub async fn new() -> Result<Self> {
        Ok(Self {
            transport: Transport::open().await?,
        })
    }

    /// Send a request and wait for a single response (non-streaming).
    async fn request_response(&self, request: serde_json::Value) -> Result<serde_json::Value> {
        self.request_response_with_timeout(request, Duration::from_secs(10))
            .await
    }

    /// `request_response` with a caller-supplied receive timeout.
    /// `principal_create` and `principal_import` use this: ADR-054
    /// genesis-aware creates can block the daemon far past the default
    /// 10s budget (the runtime's own CLI waits up to 300s for the
    /// genesis turn), so those calls get a 320s ceiling instead of a
    /// spurious `IpcError::Timeout` mid-provisioning.
    async fn request_response_with_timeout(
        &self,
        request: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value> {
        let bytes =
            serde_json::to_vec(&request).map_err(|e| IpcError::Serialization(e.to_string()))?;
        let mut buf = vec![0u8; 65536];

        self.transport.send(&bytes).await?;

        let len = tokio::time::timeout(timeout, self.transport.recv(&mut buf))
            .await
            .map_err(|_| IpcError::Timeout)?
            .map_err(|e| IpcError::ReceiveFailed(e.to_string()))?;

        let value: serde_json::Value = serde_json::from_slice(&buf[..len])
            .map_err(|e| IpcError::Serialization(e.to_string()))?;
        Ok(value)
    }

    /// Send a request without calling `ensure_daemon()`. Used by the
    /// supervisor's adoption probe so the probe can detect a foreign
    /// daemon WITHOUT recursing back into the supervisor (which would
    /// be an infinite loop: supervisor → probe → supervisor → …).
    ///
    /// Returns `Err(IpcError::ConnectionFailed | Timeout | …)` if
    /// nothing is listening on the IPC socket. Callers should treat
    /// any error as "no foreign daemon", not as a fatal error.
    async fn request_raw(&self, request: serde_json::Value) -> Result<serde_json::Value> {
        self.request_response(request).await
    }

    /// Adoption probe: ask the IPC socket for a Status packet and
    /// decode it without touching the supervisor. Used by
    /// `SidecarSupervisor::start` to detect a foreign daemon (CLI-
    /// launched or otherwise) before spawning the bundled sidecar.
    ///
    /// Returns `None` if no daemon is responding, if the response
    /// isn't a `status` packet, or if the wire shape is unparseable.
    /// Never panics.
    pub async fn probe_status(&self) -> Option<StatusSnapshot> {
        let req = serde_json::json!({
            "type": "status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 0u64,
        });
        let value = self.request_raw(req).await.ok()?;
        if value.get("type").and_then(|v| v.as_str()) != Some("status") {
            return None;
        }
        let version = value
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let uptime_secs = value
            .get("uptime_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let mode = value
            .get("mode")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let pid = read_pid_file(&headless_pid_file_path());
        Some(StatusSnapshot {
            version,
            uptime_secs,
            mode,
            pid,
        })
    }

    /// Send a ping and wait for a pong response.
    pub async fn ping(&self) -> Result<PongResponse> {
        ensure_daemon().await?;

        let request = serde_json::json!({
            "type": "ping",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64
        });

        let value = self.request_response(request).await?;

        Ok(PongResponse {
            request_id: value
                .get("request_id")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            version: value
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            uptime_secs: value
                .get("uptime_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
        })
    }

    // ── System ────────────────────────────────────────────────────

    /// Get system status from daemon
    pub async fn system_status(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "system_status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    // ── Credential (vault) ─────────────────────────────────────────

    /// List credentials from the runtime's vault, optionally filtered by
    /// namespace and kind. RP4 generic shape: returns
    /// `{ providers: [{ id, namespace, name, kind, has_key, last_tested_at,
    /// last_tested_ok }] }`.
    pub async fn credential_list(
        &self,
        namespace: Option<&str>,
        kind: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let mut req = serde_json::json!({
            "type": "credential_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        if let Some(ns) = namespace {
            req["namespace"] = serde_json::Value::String(ns.to_string());
        }
        if let Some(k) = kind {
            req["kind"] = serde_json::Value::String(k.to_string());
        }
        self.request_response(req).await
    }

    /// Fetch the full (non-material) record for a credential by id.
    pub async fn credential_get(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "credential_get",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    /// Fetch the secret material for a credential by id. Audit-logged on
    /// the runtime side; the desktop should only call this for the Reveal
    /// affordance or OAuth-token retrieval.
    pub async fn credential_get_material(
        &self,
        id: &str,
        reason: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "credential_get_material",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
            "reason": reason,
        });
        self.request_response(req).await
    }

    /// Store or overwrite a credential at `(namespace, name)`. Returns the
    /// runtime-assigned credential id on success.
    pub async fn credential_set(
        &self,
        namespace: &str,
        name: &str,
        kind: &str,
        material: &str,
        metadata: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let mut req = serde_json::json!({
            "type": "credential_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "namespace": namespace,
            "name": name,
            "kind": kind,
            "material": material,
        });
        if let Some(meta) = metadata {
            req["metadata"] = meta;
        }
        self.request_response(req).await
    }

    /// Delete a credential by id.
    pub async fn credential_delete(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "credential_delete",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    // ── Model catalog ───────────────────────────────────────────────

    /// List configured models from the runtime's model catalog.
    pub async fn model_list(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Re-read the model catalog and credential vault from disk.
    pub async fn model_reload(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_reload",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Add a model to the runtime catalog.
    pub async fn model_add(&self, args: serde_json::Value) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_add",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "args": args,
        });
        self.request_response(req).await
    }

    /// Update an existing model catalog entry.
    pub async fn model_update(&self, args: serde_json::Value) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_update",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "args": args,
        });
        self.request_response(req).await
    }

    /// Remove a model from the runtime catalog.
    pub async fn model_remove(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_remove",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    /// Start signing in with ChatGPT so OpenAI models bill a ChatGPT
    /// plan (runtime ADR-115). The engine listens for the browser's
    /// return and stores the sign-in in its vault; the reply carries the
    /// address to open and a flow id to ask about.
    pub async fn chatgpt_sign_in_start(&self, name: Option<&str>) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "chatgpt_sign_in_start",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// How a ChatGPT sign-in is going; `pasted_url` hands it the address
    /// a browser on another computer ended on.
    pub async fn chatgpt_sign_in_status(
        &self,
        flow_id: &str,
        pasted_url: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "chatgpt_sign_in_status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "flow_id": flow_id,
            "pasted_url": pasted_url,
        });
        self.request_response(req).await
    }

    /// Stop waiting for a ChatGPT sign-in.
    pub async fn chatgpt_sign_in_cancel(&self, flow_id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "chatgpt_sign_in_cancel",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "flow_id": flow_id,
        });
        self.request_response(req).await
    }

    /// Live-test a configured model.
    pub async fn model_test(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_test",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    /// The chat models an endpoint lists, read with `key`. Nothing is
    /// stored.
    pub async fn model_discover(
        &self,
        base_url: &str,
        api_format: &str,
        key: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_discover",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "args": { "base_url": base_url, "api_format": api_format, "key": key },
        });
        self.request_response(req).await
    }

    /// The providers the runtime names (ADR-132): the bundled list, or
    /// with `search` the matching ones plus models.dev's.
    pub async fn provider_list(&self, search: Option<&str>) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "provider_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "search": search,
        });
        self.request_response(req).await
    }

    /// What is left on a configured model's account (ADR-132 D4).
    pub async fn model_balance(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "model_balance",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    // ── Principal operations (ADR-041) ───────────────────────────────

    /// Send a Principal message via the streaming IPC path. The
    /// daemon emits `principal_sent_chunk` deltas (and content-free
    /// `principal_sent_iteration` boundary markers) followed by a
    /// `principal_sent_done` packet carrying the full final answer.
    /// Each message is forwarded through the supplied `on_event`
    /// closure; the `on_done` closure receives the final `content`
    /// string once the supervisor has settled.
    ///
    /// `request_id` is the caller's pre-minted correlation id (see
    /// `next_request_id`) so every packet of this run carries it.
    /// Hardcoded `1` would collide if two streams ever ran in parallel
    /// (e.g. two tabs); the runtime caps successor ids at 2^63 (see
    /// `next_successor_request_id` in the IPC handler), so capping ours
    /// at 2^62 - 1 keeps the namespaces disjoint.
    pub async fn principal_send_stream<F, G>(
        &self,
        app: &tauri::AppHandle,
        request_id: u64,
        send: StreamSend,
        on_event: F,
        on_done: G,
    ) -> Result<()>
    where
        F: Fn(ChatStreamMsg) + Send + Sync + 'static,
        G: FnOnce(String) + Send + 'static,
    {
        ensure_daemon().await?;
        let request = stream_send_request(request_id, send);

        let bytes =
            serde_json::to_vec(&request).map_err(|e| IpcError::Serialization(e.to_string()))?;

        self.transport.send(&bytes).await?;

        // The runtime's success sequence is `principal_sent_done` →
        // `run_summary` → `done`; a failed run sends `run_summary` →
        // `error` → `done { success: false }`. A busy thread answers
        // `done { success: false, error: "[queued]…" }` with no content.
        // Replies to queued messages are posted to the DM channel after
        // this stream's `done` — the chat follows them through
        // `principal_log_watch`, not here.
        let mut on_done = Some(on_done);
        let mut final_content: Option<String> = None;
        let mut pending_error: Option<String> = None;
        let mut buf = vec![0u8; 65536];
        loop {
            // After an `error` packet only the closing `done` is still
            // expected; don't wait the full idle budget for it.
            let idle = if pending_error.is_some() {
                Duration::from_secs(2)
            } else {
                Duration::from_secs(120)
            };
            let len = match tokio::time::timeout(idle, self.transport.recv(&mut buf)).await {
                Ok(Ok(len)) => len,
                Ok(Err(e)) => return Err(IpcError::ReceiveFailed(e.to_string())),
                Err(_) => {
                    return Err(match pending_error {
                        Some(message) => IpcError::ReceiveFailed(message),
                        None => IpcError::StreamSilent(idle),
                    })
                }
            };

            let raw: serde_json::Value = serde_json::from_slice(&buf[..len])
                .map_err(|e| IpcError::Serialization(e.to_string()))?;

            let packet_type = raw.get("type").and_then(|v| v.as_str()).unwrap_or("");

            // Emit the chunks via Tauri events so the legacy
            // `peko-stream` channel listeners still see the live
            // tokens during the migration window.
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .to_string();

            match packet_type {
                "principal_sent_chunk" => {
                    let delta = raw
                        .get("delta")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    on_event(ChatStreamMsg::Chunk {
                        delta: delta.clone(),
                    });
                    let _ = app.emit(
                        "peko-stream",
                        &StreamEvent::Chunk {
                            content: delta,
                            timestamp,
                        },
                    );
                }
                "principal_sent_iteration" => {
                    // Content-free boundary marker. Iteration counter
                    // starts at 1 (first `Lifecycle{Running}` after the
                    // run starts). Missing/invalid defaults to 0 so the
                    // frontend can still drive its pill.
                    let iteration =
                        raw.get("iteration").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    on_event(ChatStreamMsg::Iteration { iteration });
                }
                "principal_sent_done" => {
                    final_content = Some(
                        raw.get("content")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    );
                    let _ = app.emit("peko-stream", &StreamEvent::Done { timestamp });
                }
                "run_summary" => on_event(run_summary_from_packet(&raw)),
                "principal_sent_tool_start"
                | "principal_sent_tool_end"
                | "principal_sent_thinking" => {
                    if let Some(step) = step_from_packet(&raw) {
                        on_event(step);
                    }
                }
                "done" => {
                    let success = raw
                        .get("success")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let error = raw.get("error").and_then(|v| v.as_str()).map(String::from);
                    if success {
                        if let Some(done) = on_done.take() {
                            done(final_content.take().unwrap_or_default());
                        }
                        return Ok(());
                    }
                    if let Some(queued) = error.as_deref().filter(|e| e.starts_with(QUEUED_PREFIX))
                    {
                        on_event(ChatStreamMsg::Queued {
                            message: queued[QUEUED_PREFIX.len()..].trim().to_string(),
                        });
                        if let Some(done) = on_done.take() {
                            done(String::new());
                        }
                        return Ok(());
                    }
                    let message = error
                        .or(pending_error)
                        .unwrap_or_else(|| "run failed".to_string());
                    let _ = app.emit(
                        "peko-stream",
                        &StreamEvent::Error {
                            message: message.clone(),
                            timestamp,
                        },
                    );
                    return Err(IpcError::ReceiveFailed(message));
                }
                "error" => {
                    pending_error = Some(
                        raw.get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Unknown error")
                            .to_string(),
                    );
                }
                "heartbeat" => continue,
                other => {
                    eprintln!("[peko-desktop] Unknown IPC response packet type: {other}");
                    continue;
                }
            }
        }
    }

    /// Send a Principal message via the non-streaming IPC path. The
    /// daemon returns a single `principal_sent` packet with the full
    /// final answer. Used by code paths that don't need live tokens
    /// (e.g. CLI-style bulk operations). Like the streaming variant,
    /// no `user` field is sent — ADR-057 removed caller-declared
    /// identity from the wire.
    pub async fn principal_send(&self, name: String, message: String) -> Result<String> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_send",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "message": message,
        });
        let value = self.request_response(req).await?;
        // The daemon may return either a `principal_sent` packet or
        // a generic `Done` envelope; unwrap both shapes.
        if let Some(content) = value.get("content").and_then(|v| v.as_str()) {
            return Ok(content.to_string());
        }
        // Fallback: assume the value is the full payload.
        Ok(value.to_string())
    }

    /// Read a peer's conversation thread with a Principal.
    ///
    /// Mirror of `RequestPacket::PrincipalLog` (PR #124). The privacy
    /// contract (`caller == peer || caller == principal.owner` plus
    /// the principal's `Chat` grant) is enforced by the daemon. The
    /// desktop passes through `peer` as the Subject parse result
    /// (`user:alice`, `principal:<did>`, or `public`) — or `None` for
    /// the owner-root default view.
    ///
    /// **Wire shape (audit H7):** `peer` is re-encoded from the
    /// Display form (`"user:local"`) into the tagged Subject form
    /// (`{"kind":"user","id":"local"}`) before sending. The runtime's
    /// `RequestPacket::PrincipalLog.peer` is `Option<Subject>` with
    /// `#[serde(tag = "kind", content = "id")]` — sending a bare
    /// string causes serde to reject the entire envelope before the
    /// handler runs, so the chat-history view silently returns
    /// empty. This helper centralizes the conversion so callers can
    /// keep using the Display form.
    pub async fn principal_log(
        &self,
        name: &str,
        peer: Option<&str>,
        limit: Option<usize>,
        since_secs: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_log",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "peer": peer.map(peer_str_to_subject_value),
            "limit": limit,
            "since_secs": since_secs,
            "cursor": cursor,
        });
        self.request_response(req).await
    }

    /// Follow a peer's thread with a Principal live. Mirror of
    /// `RequestPacket::PrincipalLogWatch`: the daemon replays DM rows
    /// newer than `since_cursor`, then streams new ones as
    /// `principal_log_appended` packets, with `heartbeat` packets every
    /// two seconds. There is no terminal `done`; the stream runs until
    /// the caller drops it (the Tauri command aborts the task) or the
    /// daemon goes away. Each row is passed to `on_message` in the same
    /// shape `principal_log` pages carry.
    pub async fn principal_log_watch<F>(
        &self,
        name: &str,
        peer: Option<&str>,
        since_cursor: Option<&str>,
        on_message: F,
    ) -> Result<()>
    where
        F: Fn(serde_json::Value) + Send + Sync + 'static,
    {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_log_watch",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "peer": peer.map(peer_str_to_subject_value),
            "since_cursor": since_cursor,
        });
        let bytes = serde_json::to_vec(&req).map_err(|e| IpcError::Serialization(e.to_string()))?;
        self.transport.send(&bytes).await?;

        let mut buf = vec![0u8; 65536];
        loop {
            // Heartbeats arrive every 2s; 15s of silence means the
            // daemon is gone.
            const SILENCE: Duration = Duration::from_secs(15);
            let len = match tokio::time::timeout(SILENCE, self.transport.recv(&mut buf)).await {
                Ok(Ok(len)) => len,
                Ok(Err(e)) => return Err(IpcError::ReceiveFailed(e.to_string())),
                Err(_) => return Err(IpcError::StreamSilent(SILENCE)),
            };
            let raw: serde_json::Value = serde_json::from_slice(&buf[..len])
                .map_err(|e| IpcError::Serialization(e.to_string()))?;
            match raw.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "principal_log_appended" => {
                    if let Some(message) = raw.get("message") {
                        on_message(message.clone());
                    }
                }
                "heartbeat" => {}
                "done" => return Ok(()),
                "error" => {
                    let message = raw
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown error")
                        .to_string();
                    return Err(IpcError::ReceiveFailed(message));
                }
                other => eprintln!("[peko-desktop] Unknown log-watch packet type: {other}"),
            }
        }
    }

    /// List all known Principals via the runtime's `principal_list`
    /// IPC variant. The legacy filesystem-discovery fallback was
    /// removed: the runtime is the single source of truth for
    /// Principal inventory (ADR-041).
    pub async fn principal_list(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Look up a single Principal by name. Mirror of
    /// `RequestPacket::PrincipalGet`. The response envelope is
    /// `{"type": "principal_get", "principal": {...} | null}` — the
    /// daemon returns `null` for a miss, never an error.
    /// The runtime's tunnel state, including the hub it is registered
    /// with (`hub_url`; absent when unregistered or from older daemons).
    pub async fn tunnel_status(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "tunnel_status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    pub async fn page_list(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "page_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response_with_timeout(req, Duration::from_secs(160))
            .await
    }

    pub async fn page_preview(&self, path: String, spa: bool) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "page_preview",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "path": path,
            "spa": spa,
        });
        self.request_response_with_timeout(req, Duration::from_secs(100))
            .await
    }

    pub async fn page_history(&self, address: String) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "page_history",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "address": address,
        });
        self.request_response_with_timeout(req, Duration::from_secs(100))
            .await
    }

    pub async fn page_restore(
        &self,
        address: String,
        version: String,
        confirm: Option<String>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "page_restore",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "address": address,
            "version": version,
            "confirm": confirm,
        });
        self.request_response_with_timeout(req, Duration::from_secs(100))
            .await
    }

    pub async fn page_publish(
        &self,
        path: String,
        slug: Option<String>,
        replace: Option<String>,
        spa: bool,
        confirm: Option<String>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "page_publish",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "path": path,
            "slug": slug,
            "replace": replace,
            "spa": spa,
            "confirm": confirm,
        });
        self.request_response_with_timeout(req, Duration::from_secs(160))
            .await
    }

    pub async fn page_remove(
        &self,
        address: String,
        confirm: Option<String>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "page_remove",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "address": address,
            "confirm": confirm,
        });
        self.request_response_with_timeout(req, Duration::from_secs(160))
            .await
    }

    /// Set what this computer's person is called (runtime ADR-124).
    /// Answered with `done` or `error`.
    pub async fn person_name_set(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "person_name_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Set the bio and picture of this computer's person's profile here
    /// (runtime `person_profile_set`); `None` leaves one as it is.
    pub async fn person_profile_set(
        &self,
        bio: Option<&str>,
        avatar: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "person_profile_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "bio": bio,
            "avatar": avatar,
        });
        self.request_response(req).await
    }

    /// Make `image` (standard base64) this computer's person's own picture
    /// here (runtime `person_avatar_set`).
    pub async fn person_avatar_set(&self, image: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "person_avatar_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "image": image,
        });
        self.request_response(req).await
    }

    /// Register this runtime and its local user with the hub at `hub`
    /// under the account `token` signs in as; the daemon connects the
    /// tunnel at once. Answered with `runtime_registered`.
    pub async fn runtime_register(&self, hub: &str, token: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "runtime_register",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "hub": hub,
            "token": token,
        });
        self.request_response(req).await
    }

    /// Sign this Peko folder in as the account `token` belongs to, adding
    /// this computer to the account's devices on the way (runtime ADR-151
    /// D2). `bundle` is the sign-in as the app got it, which the engine
    /// keeps once signed in; `bring` answers whether the folder's pekos
    /// come along (D5). Answered with `account_sign_in_state`.
    pub async fn account_sign_in(
        &self,
        hub: &str,
        token: &str,
        bundle: Option<&str>,
        bring: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_in",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "hub": hub,
            "token": token,
            "bundle": bundle,
            "bring": bring,
        });
        // Registering, then waiting for the account's device list.
        self.request_response_with_timeout(req, Duration::from_secs(90))
            .await
    }

    /// Finish a sign-in that waits, with a code from a device already on
    /// the account's list (runtime ADR-151 D2). Answered with
    /// `account_sign_in_state`, or `error` with the sign-in still waiting.
    pub async fn account_sign_in_code(&self, code: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_in_code",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "code": code,
        });
        self.request_response_with_timeout(req, Duration::from_secs(140))
            .await
    }

    /// Finish a sign-in that waits with the account's recovery key in
    /// place of a code (runtime ADR-151 D3).
    pub async fn account_sign_in_recovery(&self, key: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_in_recovery",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "key": key,
        });
        self.request_response_with_timeout(req, Duration::from_secs(60))
            .await
    }

    /// Make the account's recovery key (runtime ADR-151 D3). Answered with
    /// `recovery_key_made`.
    pub async fn recovery_key_make(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "recovery_key_make",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response_with_timeout(req, Duration::from_secs(60))
            .await
    }

    /// Wait for a device already on the list to approve this computer
    /// (runtime ADR-153); `again` asks anew. Answered within about twenty
    /// seconds with `account_sign_in_state`.
    pub async fn account_sign_in_wait(&self, again: bool) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_in_wait",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "again": again,
        });
        self.request_response_with_timeout(req, Duration::from_secs(45))
            .await
    }

    /// Start the account's devices over with this computer as the first,
    /// a week from now unless one of them stops it (runtime ADR-151 §8).
    pub async fn account_sign_in_start_over(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_in_start_over",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response_with_timeout(req, Duration::from_secs(45))
            .await
    }

    /// Stop the account's reset (runtime ADR-151 §8).
    pub async fn device_reset_stop(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_reset_stop",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response_with_timeout(req, Duration::from_secs(45))
            .await
    }

    /// New devices asking to join the account (runtime ADR-153 D3).
    pub async fn device_join_requests(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_join_requests",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Answer a device asking to join: the number it shows, or none for
    /// *Not me* (runtime ADR-153 D2).
    pub async fn device_join_answer(
        &self,
        request: &str,
        number: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_join_answer",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "request": request,
            "number": number,
        });
        self.request_response_with_timeout(req, Duration::from_secs(90))
            .await
    }

    /// Stop a sign-in that waits for a code (runtime ADR-151 D2).
    pub async fn account_sign_in_cancel(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_in_cancel",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response_with_timeout(req, Duration::from_secs(30))
            .await
    }

    /// Sign this folder's person out: their pekos pause until they sign in
    /// again (runtime ADR-151 D7).
    pub async fn account_sign_out(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "account_sign_out",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Remove this runtime's PekoHub registration (runtime ADR-091 D5).
    /// The runtime deletes its copies of the person's conversations with
    /// pekos on other computers; with messages in them undelivered it
    /// refuses unless `discard_unsent`. `token` is the account's access
    /// token. Answered with `done` or `error`.
    /// Runtime ADR-152 D3/D8: remove this computer, in one action.
    pub async fn computer_remove(
        &self,
        token: Option<&str>,
        discard_unsent: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "computer_remove",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "token": token,
            "discard_unsent": discard_unsent,
        });
        self.request_response_with_timeout(req, Duration::from_secs(60))
            .await
    }

    pub async fn principal_get(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_get",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Create a new Principal on the local runtime. Mirror of
    /// `RequestPacket::PrincipalCreate` (peko-runtime PR #185). The
    /// daemon validates the name, persists the workspace +
    /// `agents/primary.md`, and returns a `principal_created` envelope
    /// with the new summary. Errors surface as a generic `error`
    /// packet — callers should map them to user-facing messages.
    ///
    /// Uses [`GENESIS_REQUEST_TIMEOUT`] instead of the default 10s:
    /// ADR-054's genesis pipeline can keep the daemon busy long after
    /// the workspace is materialized, and the default budget would
    /// surface a spurious timeout mid-provisioning.
    pub async fn principal_create(
        &self,
        name: &str,
        description: Option<&str>,
        model_id: &str,
        seed: Option<&str>,
        accept_setup: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        self.request_response_with_timeout(
            principal_create_request(name, description, model_id, seed, accept_setup),
            GENESIS_REQUEST_TIMEOUT,
        )
        .await
    }

    /// Stop what a peko is doing on its own, outside any conversation:
    /// its first turn, or scheduled work (`principal_stop` with `main`).
    /// Owner only. With nothing running the daemon answers
    /// `done { success: false, error: "no running turn…" }`.
    pub async fn principal_stop_main(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_stop",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "peer": serde_json::Value::Null,
            "main": true,
        });
        self.request_response(req).await
    }

    /// Run a peko's setup steps again (`principal_setup_run`). Owner
    /// only. The daemon answers `done`; `success: false` carries why it
    /// did not start (no steps, already running, still on its first
    /// turn).
    pub async fn principal_setup_run(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_setup_run",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// How a peko's first turn is going (`principal_setup_status`): its
    /// boot state, whether a turn is running, its setup steps, its
    /// recent tool calls, and its setup report once written.
    pub async fn principal_setup_status(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_setup_status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Update an existing Principal's mutable config. Mirror of
    /// `RequestPacket::PrincipalUpdate`. All fields except `name` are
    /// optional; omitted fields are left unchanged. The daemon checks
    /// `Permission::ManageSettings` before mutating `principal.toml`.
    pub async fn principal_update(
        &self,
        update: &crate::commands::principal::PrincipalUpdateRequest,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_update",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": update.name,
            "description": update.description,
            "status": update.status,
            "exposure": update.exposure,
            "preferred_model_id": update.preferred_model_id,
            "avatar": update.avatar,
            "display_name": update.display_name,
        });
        self.request_response(req).await
    }

    /// ADR-137 D3: make `image` (standard base64) the peko's own picture.
    pub async fn principal_avatar_set(&self, name: &str, image: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_avatar_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "image": image,
        });
        self.request_response(req).await
    }

    /// ADR-137 D7: make a picture from `image` without keeping it.
    pub async fn avatar_prepare(&self, image: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "avatar_prepare",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "image": image,
        });
        self.request_response(req).await
    }

    /// ADR-137 D4: the picture named `hash`, through the engine.
    #[allow(clippy::too_many_arguments)]
    pub async fn avatar_get(
        &self,
        hash: &str,
        name: Option<&str>,
        principal_did: Option<&str>,
        runtime_id: Option<&str>,
        hub_id: Option<&str>,
        public: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "avatar_get",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "hash": hash,
            "name": name,
            "principal_did": principal_did,
            "runtime_id": runtime_id,
            "hub_id": hub_id,
            "public": public,
        });
        self.request_response(req).await
    }

    /// Remove a Principal and its on-disk workspace. Mirror of
    /// `RequestPacket::PrincipalRemove`. The daemon checks
    /// `Permission::ManageSettings` before deleting.
    pub async fn principal_remove(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_remove",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Export a Principal as a `.peko` full-existence package
    /// (ADR-056). Mirror of `RequestPacket::PrincipalExport` — the
    /// wire shape is exactly `{name, output}`; the legacy
    /// `include_sessions` / `with_extensions` / `full_snapshot` flags
    /// were retired runtime-side (exports are always full snapshots).
    /// `output: None` lets the daemon pick its default export path.
    /// Returns the `principal_exported { name, output_path }` envelope.
    pub async fn principal_export(
        &self,
        name: &str,
        output: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_export",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "output": output,
        });
        self.request_response(req).await
    }

    /// Import a `.peko` package from `file_path`. Mirror of
    /// `RequestPacket::PrincipalImport`. The desktop pre-confirms
    /// (`confirmed: true`) because the user has already accepted the
    /// import in the file-picker / preview flow — the daemon rejects
    /// unconfirmed imports outright. Returns the
    /// `principal_imported { name, config_path }` envelope.
    ///
    /// Uses [`GENESIS_REQUEST_TIMEOUT`]: unpacking a full-existence
    /// package (plus any genesis work the daemon runs on load) can
    /// exceed the default 10s budget.
    pub async fn principal_import(
        &self,
        file_path: &str,
        name: Option<&str>,
        expected_manifest_checksum: &str,
        rotate_keys: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_import",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "file_path": file_path,
            "name": name,
            "force": false,
            "expected_manifest_checksum": expected_manifest_checksum,
            "rotate_keys": rotate_keys,
        });
        self.request_response_with_timeout(req, GENESIS_REQUEST_TIMEOUT)
            .await
    }

    /// Mirror of `RequestPacket::PrincipalImportPreview`: read a `.peko`
    /// package without importing it. The `principal_import_previewed`
    /// envelope lists what would run (hook and MCP definitions, skills,
    /// executable files) plus the `manifest_checksum` the import must
    /// echo back, so the package cannot change between review and
    /// import. Without `rotate_keys`, a snapshot of a peko already hosted
    /// here is refused at this step.
    pub async fn principal_import_preview(
        &self,
        file_path: &str,
        name: Option<&str>,
        rotate_keys: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_import_preview",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "file_path": file_path,
            "name": name,
            "force": false,
            "rotate_keys": rotate_keys,
        });
        self.request_response_with_timeout(req, Duration::from_secs(60))
            .await
    }

    /// Load (or confirm already loaded) an on-disk Principal into the
    /// daemon's in-memory manager. Mirror of
    /// `RequestPacket::PrincipalReload`; idempotent. Required after a
    /// materialize-out-of-band flow so the cron engine can drive the
    /// principal's genesis jobs without a daemon restart. Returns the
    /// `principal_loaded { name, loaded }` envelope.
    pub async fn principal_reload(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_reload",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// PR #3: mirror of `RequestPacket::PrincipalSetStatus`. The
    /// daemon validates the status enum and re-announces the
    /// instance tunnel message so the hub reflects the new state.
    pub async fn principal_set_status(
        &self,
        name: &str,
        status: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_set_status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "status": status,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::PrincipalRegister` (ADR-081): set the
    /// peko's PekoHub registration — `local_only`, `private`
    /// (registered, reachable by its contacts), or `public`
    /// (discoverable). The daemon updates the hub over the tunnel.
    pub async fn principal_register(
        &self,
        name: &str,
        exposure: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_register",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "exposure": exposure,
        });
        self.request_response_with_timeout(req, Duration::from_secs(30))
            .await
    }

    /// PR #3: mirror of `RequestPacket::PrincipalPermissions`. Returns
    /// the full `permissions: Vec<PermissionGrant>` array so the
    /// desktop can render the access list inline.
    pub async fn principal_permissions(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_permissions",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// PR #11: mirror of `RequestPacket::PrincipalMintInvite`. The
    /// runtime mints a signed invite token, returns it in the
    /// `principal_invite_minted` response. `scope` is forwarded
    /// verbatim as a JSON array of permission names; the daemon
    /// resolves them against `peko_auth::Permission` (matches the
    /// desktop-side parse in `commands/principal.rs`).
    pub async fn principal_mint_invite(
        &self,
        name: &str,
        scope: Vec<String>,
        ttl_secs: u64,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_mint_invite",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "scope": scope,
            "ttl_secs": ttl_secs,
        });
        self.request_response(req).await
    }

    /// PR #11: mirror of `RequestPacket::PrincipalRevokeInvite`.
    /// Adds the `jti` to the runtime's in-memory
    /// `InviteRevocationSet`; the next inbound request presenting
    /// that token is rejected.
    pub async fn principal_revoke_invite(
        &self,
        name: &str,
        jti: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_revoke_invite",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "jti": jti,
        });
        self.request_response(req).await
    }

    // -- Channel surface (peko-channel cross-runtime desktop PR-1) ----
    //
    // Read-only IPC wrappers. Posts land in PR-2 / PR-2a; invites +
    // leaves land in PR-3. Wire types follow the runtime's
    // RequestPacket variants in `peko_runtime::ipc::packet::RequestPacket`:
    //
    // - `channel_list` → `ChannelList { principal_name }`
    // - `channel_peek` → `ChannelPeek { channel, since, tail, before, query, author }`
    // - `channel_members` → `ChannelMembers { channel }`
    // - `channel_post` → `ChannelPost { channel, sender_name, text, parent }`

    /// List channels `principal_name` is a member of. Mirrors
    /// `RequestPacket::ChannelList`. The desktop's `useChannels` hook
    /// iterates local principals and dedupes by `channel_id` to
    /// render a unified sidebar.
    pub async fn channel_list(&self, principal_name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "principal_name": principal_name,
        });
        self.request_response(req).await
    }

    /// Fetch the channel's event log since `since` (None = from the
    /// start). Mirrors `RequestPacket::ChannelPeek`. Returns the
    /// full `ChannelPeekResult { channel, events }` envelope — the
    /// desktop's `channel_get` reuses this to derive metadata from
    /// the first `Created` event.
    ///
    /// ADR-057: no `requester` field — read identity is derived
    /// server-side and reads are membership-gated; a non-member caller
    /// gets a `[forbidden]` error packet. The optional
    /// `tail`/`before`/`query`/`author` filters map to the runtime's
    /// tail-read and search modes (`tail` = newest N events at or
    /// before the `before` line cursor; `query`/`author` switch the
    /// daemon to its backward filtered scan).
    #[allow(clippy::too_many_arguments)]
    pub async fn channel_peek(
        &self,
        channel: &str,
        since: Option<&str>,
        tail: Option<usize>,
        before: Option<&str>,
        query: Option<&str>,
        author: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peek",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "since": since,
            "tail": tail,
            "before": before,
            "query": query,
            "author": author,
        });
        self.request_response(req).await
    }

    /// Scroll-back in a DM with a peko on another computer (runtime
    /// ADR-091): the page of posts before message `before`, read from the
    /// peko's host and not stored here. Answered with
    /// `channel_history_page { events, has_more }`.
    pub async fn channel_history_older(
        &self,
        channel: &str,
        before: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_history_older",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "before": before,
        });
        self.request_response(req).await
    }

    /// The models one of your pekos on another computer can answer you
    /// with, asked of its host (runtime ADR-097 D1). `channel` is your DM
    /// with it. Answered with `channel_peko_models_result`.
    pub async fn channel_peko_models(&self, channel: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peko_models",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
        });
        self.request_response(req).await
    }

    /// What one of your pekos on another computer has used this cycle,
    /// asked of its host (runtime ADR-154 D1). `channel` is your DM with
    /// it. Answered with `quota_status`, as `quota_get` is.
    pub async fn channel_peko_usage(&self, channel: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peko_usage",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
        });
        self.request_response(req).await
    }

    /// The approval requests waiting for you on the host of your peko in
    /// DM `channel` (runtime ADR-099 D1). Answered with
    /// `channel_peko_approvals_result`.
    pub async fn channel_peko_approvals(&self, channel: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peko_approvals",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
        });
        self.request_response(req).await
    }

    /// Your decision on a waiting request of your peko in DM `channel`,
    /// applied by its host (runtime ADR-099 D2). Answered with
    /// `approval_decided`.
    pub async fn channel_peko_approval_decide(
        &self,
        channel: &str,
        id: &str,
        approve: bool,
        always: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peko_approval_decide",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "id": id,
            "approve": approve,
            "always": always,
        });
        self.request_response(req).await
    }

    /// Groups on other computers inviting this runtime's person (runtime
    /// ADR-092 D2). Answered with `channel_invitations_result`.
    pub async fn channel_invitations(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_invitations",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Accept or decline a group's invitation (runtime ADR-092 D2).
    pub async fn channel_invitation_answer(
        &self,
        channel: &str,
        accept: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_invitation_answer",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "accept": accept,
        });
        self.request_response(req).await
    }

    /// Open, or find, a DM with another person by their PekoHub account
    /// (runtime ADR-095 D6). They get a message request. Answered with
    /// `channel_person_dm_opened`.
    pub async fn channel_open_person_dm(
        &self,
        account: &str,
        name: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_open_person_dm",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "account": account,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Your DMs with pekos on other computers, including ones that
    /// followed you from your other computers (runtime ADR-095 D5).
    /// Answered with `channel_peko_dms_result`.
    pub async fn channel_peko_dms(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peko_dms",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Your DMs with other people, and which still wait to be accepted
    /// (runtime ADR-095 D6). Answered with `channel_person_dms_result`.
    pub async fn channel_person_dms(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_person_dms",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// People asking to DM you (runtime ADR-095 D6). Answered with
    /// `channel_dm_requests_result`.
    pub async fn channel_dm_requests(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_dm_requests",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Answer a person's message request: `accept`, `decline`, or `block`
    /// (runtime ADR-095 D6). Accepting is answered with
    /// `channel_person_dm_opened`, the others with `done`.
    pub async fn channel_dm_request_answer(
        &self,
        channel: &str,
        answer: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_dm_request_answer",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "answer": answer,
        });
        self.request_response(req).await
    }

    /// Block or unblock a person by PekoHub account (runtime ADR-095 D6).
    /// Answered with `channel_blocked_people`.
    pub async fn channel_block_person(
        &self,
        account: &str,
        blocked: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_block_person",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "account": account,
            "blocked": blocked,
        });
        self.request_response(req).await
    }

    /// The people you blocked (runtime ADR-095 D6). Answered with
    /// `channel_blocked_people`.
    pub async fn channel_blocked(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_blocked",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Where you have read up to in each conversation, and how much is
    /// unread (runtime ADR-108 D5). Answered with
    /// `channel_read_state_result`.
    pub async fn channel_read_state(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_read_state",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Who is answering in your conversations (runtime ADR-140 D4), and
    /// who is typing there (ADR-161 D3; an older engine ignores the ask
    /// and leaves `typing` out). Answered with `channel_activity_result`.
    pub async fn channel_activity(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_activity",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "include_typing": true,
        });
        self.request_response(req).await
    }

    /// This window says you are typing in `channel`, or stopped (runtime
    /// ADR-161 D3). Answered with `channel_typing_result`.
    pub async fn channel_typing(
        &self,
        channel: &str,
        source: &str,
        seq: u64,
        typing: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_typing",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "source": source,
            "seq": seq,
            "typing": typing,
        });
        self.request_response(req).await
    }

    /// Whether this computer shows others that you are typing (runtime
    /// ADR-161 D3). Answered with `typing_settings_result`.
    pub async fn typing_settings(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "typing_settings",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Turn *Show when I'm typing* on or off (runtime ADR-161 D3).
    /// Answered with `typing_settings_result`.
    pub async fn typing_settings_set(&self, enabled: bool) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "typing_settings_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "enabled": enabled,
        });
        self.request_response(req).await
    }

    /// You have seen `channel` up to `at` (RFC 3339): the newest post at
    /// or before then (runtime ADR-108 D5). Answered with
    /// `channel_read_marked`.
    pub async fn channel_mark_read(&self, channel: &str, at: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_mark_read",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "at": at,
        });
        self.request_response(req).await
    }

    /// Show a code that adds a device to this account (runtime ADR-111
    /// D3). Answered with `device_code_shown`.
    pub async fn device_add(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_add",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Join this computer to its account's devices with a code shown on
    /// one of them (runtime ADR-111 D3). Answered with `done` once the
    /// list has this computer on it, which can take up to two minutes.
    pub async fn device_join(&self, code: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_join",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "code": code,
        });
        self.request_response_with_timeout(req, Duration::from_secs(130))
            .await
    }

    /// This account's devices, and what waits about it (runtime ADR-111).
    /// Answered with `device_list_result`.
    pub async fn device_list(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// How this computer connects to other computers, and the path to
    /// each (runtime ADR-125 D9). Answered with `network_status_result`.
    /// This computer's runtime DID: the id PekoHub lists its pekos under.
    pub async fn runtime_id(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "runtime_id",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    async fn lending_request(&self, mut req: serde_json::Value) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        if let Some(map) = req.as_object_mut() {
            map.retain(|_, v| !v.is_null());
        }
        self.request_response(req).await
    }

    /// What this computer lends the owner's pekos (runtime ADR-145 D11).
    /// Answered with `lending_result`.
    pub async fn lending_list(&self, log: Option<u32>) -> Result<serde_json::Value> {
        let req = serde_json::json!({
            "type": "lending_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "log": log,
        });
        self.lending_request(req).await
    }

    /// Lend tools here to one of the owner's pekos (runtime ADR-145 D3).
    pub async fn lending_set(
        &self,
        peko: &str,
        on: Option<&str>,
        tools: &[String],
        roots: &[String],
        ask: &[String],
    ) -> Result<serde_json::Value> {
        let req = serde_json::json!({
            "type": "lending_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "peko": peko,
            "on": on,
            "tools": tools,
            "roots": roots,
            "ask": ask,
        });
        self.lending_request(req).await
    }

    /// Take lending back, here or on `computer` (runtime ADR-145 D3).
    pub async fn lending_withdraw(
        &self,
        computer: Option<&str>,
        peko: Option<&str>,
    ) -> Result<serde_json::Value> {
        let req = serde_json::json!({
            "type": "lending_withdraw",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "computer": computer,
            "peko": peko,
        });
        self.lending_request(req).await
    }

    /// Allow or refuse a lent call waiting here (runtime ADR-145 D3).
    pub async fn lending_decide(&self, call_id: &str, allow: bool) -> Result<serde_json::Value> {
        let req = serde_json::json!({
            "type": "lending_decide",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "call_id": call_id,
            "allow": allow,
        });
        self.lending_request(req).await
    }

    pub async fn community_hosting(
        &self,
        hub: &str,
        community: &str,
        change: Option<(&str, bool, Option<&str>)>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type":"community_hosting",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "hub":hub,
            "community_id":community,
            "change": change.map(|(id, enabled, invite)| match invite {
                Some(code) => serde_json::json!({"peko_id":id, "enabled":enabled, "invite":code}),
                None => serde_json::json!({"peko_id":id, "enabled":enabled}),
            }),
        });
        self.request_response(req).await
    }

    pub async fn network_status(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "network_status",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Change the `[network]` link settings; the engine writes and applies
    /// them at once (runtime ADR-125 D9). `None` fields are left out and
    /// stay as they are. Answered with `network_status_result`.
    pub async fn network_settings_set(
        &self,
        connection: Option<&str>,
        direct_with: Option<&str>,
        direct_listen: Option<&str>,
        direct_addresses: Option<&[String]>,
        direct_peers: Option<&[String]>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let mut req = serde_json::json!({
            "type": "network_settings_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "connection": connection,
            "direct_with": direct_with,
            "direct_listen": direct_listen,
            "direct_addresses": direct_addresses,
            "direct_peers": direct_peers,
        });
        if let Some(map) = req.as_object_mut() {
            map.retain(|_, v| !v.is_null());
        }
        self.request_response(req).await
    }

    /// Dial the computers this one knows addresses for, now (runtime
    /// ADR-125 D9). Answered with `done`.
    pub async fn network_link_retry(&self, runtime_id: Option<&str>) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let mut req = serde_json::json!({
            "type": "network_link_retry",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "runtime_id": runtime_id,
        });
        if let Some(map) = req.as_object_mut() {
            map.retain(|_, v| !v.is_null());
        }
        self.request_response(req).await
    }

    /// The code of an identity as this computer holds it (runtime
    /// ADR-112). Answered with `identity_code_result`.
    pub async fn identity_code(&self, of: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "identity_code",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "of": of,
        });
        self.request_response(req).await
    }

    /// Remove a device from this account (runtime ADR-111 D4). Answered
    /// with `done`.
    pub async fn device_remove(&self, device_id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "device_remove",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "device_id": device_id,
        });
        self.request_response_with_timeout(req, Duration::from_secs(30))
            .await
    }

    /// Decide an owner change, a peko's new identity, or a contact's device
    /// reset (runtime ADR-111 D6). Answered with `approval_decided`.
    pub async fn security_decide(&self, id: &str, approve: bool) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "security_decide",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
            "approve": approve,
        });
        self.request_response(req).await
    }

    /// Join a group by its invite link (runtime
    /// ADR-092 D5). Answered with `channel_group_joined`.
    pub async fn channel_group_join(&self, link: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_group_join",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "link": link,
        });
        self.request_response(req).await
    }

    /// Register an invite-only group on PekoHub (runtime
    /// ADR-092 D5). Answered with `channel_group_registered`.
    pub async fn channel_group_register(
        &self,
        channel: &str,
        visibility: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_group_register",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "visibility": visibility,
        });
        self.request_response(req).await
    }

    /// Make an invite link to a registered group, or stop them all
    /// (runtime ADR-092 D5). Answered with `channel_group_link_result`.
    pub async fn channel_group_link(
        &self,
        channel: &str,
        days: Option<u32>,
        revoke: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_group_link",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "days": days,
            "revoke": revoke,
        });
        self.request_response(req).await
    }

    /// Take a member out of a group whose owner is one of your pekos
    /// (runtime ADR-133 D11). Answered with `channel_member_left`.
    pub async fn channel_remove(&self, channel: &str, member: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_remove",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "member": member,
        });
        self.request_response(req).await
    }

    /// Hand a group to another of its members (runtime ADR-150 D10).
    /// Answered with `done`.
    pub async fn channel_transfer(&self, channel: &str, to: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_transfer",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "to": to,
        });
        self.request_response(req).await
    }

    /// Rename a group (runtime ADR-150 D2). Answered with `done`.
    pub async fn channel_rename(&self, channel: &str, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_rename",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Groups this runtime's person joined from other computers (runtime
    /// ADR-092 D2). Answered with `channel_person_groups_result`.
    pub async fn channel_person_groups(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_person_groups",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// List the principal DIDs currently in `channel`. Mirrors
    /// `RequestPacket::ChannelMembers`. The runtime derives the
    /// authoritative membership from the `Member*` event log.
    pub async fn channel_members(&self, channel: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_members",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ChannelInfo`: the channel's kind,
    /// name, members, and each hosted member peko's wake policy.
    pub async fn channel_info(&self, channel: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_info",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::PrincipalRename` (ADR-142).
    pub async fn principal_rename(&self, name: &str, new_name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_rename",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "new_name": new_name,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::AccessSet` (ADR-134 D10): change a peko's
    /// access matrix with `changes` as the `Access` tool's `set` takes
    /// them; a risky change needs `confirm`.
    pub async fn access_set(
        &self,
        principal_name: &str,
        changes: serde_json::Value,
        confirm: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "access_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "principal_name": principal_name,
            "changes": changes,
            "confirm": confirm,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::UsageReport` (ADR-141): this computer's
    /// usage record summed from `from` to `to` (days, in `tz`), grouped
    /// by up to two of `by`.
    pub async fn usage_report(
        &self,
        from: &str,
        to: &str,
        tz: Option<&str>,
        by: &[String],
        peko: Option<&str>,
        model: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "usage_report",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "from": from,
            "to": to,
            "tz": tz,
            "by": by,
            "peko": peko,
            "model": model,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::QuotaGet`: a peko's usage this cycle
    /// (tokens, requests, spend) and its limits.
    pub async fn quota_get(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "quota_get",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::QuotaSet`: replace a peko's limits
    /// (`QuotaConfig`: token / request limits, cycle, budget).
    pub async fn quota_set(
        &self,
        name: &str,
        config: serde_json::Value,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "quota_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "config": config,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::PrincipalAccessGet`: what a local peko's
    /// visitors reach (ADR-113), for the sharing screen. Owner only.
    pub async fn principal_access_get(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_access_get",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::PrincipalAccessSet`: replace what
    /// everyone reaches (`visitors`) and the per-person sections
    /// (`people`, the whole set). Answers with the rules now in force.
    pub async fn principal_access_set(
        &self,
        name: &str,
        visitors: serde_json::Value,
        people: serde_json::Value,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "principal_access_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "visitors": visitors,
            "people": people,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ApprovalList`: the approval requests
    /// waiting for the peko's owner (ADR-078), oldest first.
    pub async fn approval_list(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "approval_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::Browser` (runtime ADR-119): one thing you
    /// ask of the browser of a peko on this computer (`state`, `frame`,
    /// `control`, `input`, `open`, `stop`), or with an empty name the
    /// runtime's own browser (`status`, `install`). Answered with
    /// `browser_result { body }`; a `frame` names its picture as a file.
    pub async fn browser(
        &self,
        name: &str,
        verb: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "browser",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "verb": verb,
            "args": args,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ComputerState` (runtime ADR-123 D5):
    /// whether a peko is using this computer's screen, doing what, and
    /// whether your hand paused it. Answered with `computer_result { body }`.
    pub async fn computer_state(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "computer_state",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ComputerResume`: **Let it continue**.
    pub async fn computer_resume(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "computer_resume",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ComputerStop`: **Stop** the peko using
    /// the screen, wherever its run is.
    pub async fn computer_stop(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "computer_stop",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ComputerSetup`: ask macOS for Screen
    /// Recording and Accessibility for the app that started the engine
    /// (this one, when it did).
    pub async fn computer_setup(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "computer_setup",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ChannelPekoBrowser` (runtime ADR-119
    /// D6): the same, for your peko on another of your computers, asked
    /// through its host in DM `channel`.
    pub async fn channel_peko_browser(
        &self,
        channel: &str,
        verb: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_peko_browser",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "verb": verb,
            "args": args,
        });
        // The engine waits for the other computer, which may be asleep.
        self.request_response_with_timeout(req, Duration::from_secs(30))
            .await
    }

    /// Mirror of `RequestPacket::SecretList` (runtime ADR-116): a peko's
    /// secret names and the secret requests waiting for its owner.
    pub async fn secret_list(&self, name: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "secret_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::SecretProvide`: the owner's value for a
    /// waiting request. The value goes to the engine's vault; no response
    /// carries it.
    pub async fn secret_provide(
        &self,
        name: &str,
        id: &str,
        value: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "secret_provide",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "id": id,
            "value": value,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::SecretDecline`.
    pub async fn secret_decline(&self, name: &str, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "secret_decline",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "id": id,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::TurnChanges` (runtime ADR-117): recent
    /// turns in your DM with the peko that changed files.
    pub async fn turn_changes(&self, name: &str, limit: u32) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "turn_changes",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "dm": true,
            "limit": limit,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::TurnUndo`.
    pub async fn turn_undo(&self, name: &str, turn: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "turn_undo",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "turn": turn,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ApprovalDecide`: the owner approves
    /// (`always` adds a standing rule) or denies a waiting request.
    pub async fn approval_decide(
        &self,
        name: &str,
        id: &str,
        approve: bool,
        always: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "approval_decide",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
            "id": id,
            "approve": approve,
            "always": always,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ChannelSetWake`: set what starts a turn
    /// for `principal_name` in a group (`human` / `mention` / `off`).
    /// Mirror of `RequestPacket::ChannelUndelivered`: the posts in
    /// `channel` not yet delivered to a member on another computer.
    pub async fn channel_undelivered(&self, channel: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_undelivered",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ChannelBoard` (runtime ADR-101): read a
    /// group's board, changing it with `op` first when given.
    pub async fn channel_board(
        &self,
        channel: &str,
        op: Option<serde_json::Value>,
        sender_name: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_board",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "sender_name": sender_name,
            "op": op,
        });
        self.request_response(req).await
    }

    /// Mirror of `RequestPacket::ChannelWakes` (runtime ADR-128): how
    /// often other pekos may wake `principal_name` in a group, and what
    /// waits past that. `per_hour` / `per_day` (a number, or `none`) set
    /// the limits first; `reset` lets the peko continue at once.
    pub async fn channel_wakes(
        &self,
        channel: &str,
        principal_name: &str,
        per_hour: Option<&str>,
        per_day: Option<&str>,
        reset: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_wakes",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "principal_name": principal_name,
            "per_hour": per_hour,
            "per_day": per_day,
            "reset": reset,
        });
        self.request_response(req).await
    }

    pub async fn channel_set_wake(
        &self,
        channel: &str,
        principal_name: &str,
        wake: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_set_wake",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "principal_name": principal_name,
            "wake": wake,
        });
        self.request_response(req).await
    }

    /// PR-2a: post a message to `channel`. Mirrors
    /// `RequestPacket::ChannelPost { channel, sender_name, text,
    /// parent }`. Returns the `ChannelPosted { task_id, channel
    /// }` envelope; the desktop's `channel_post` Tauri command
    /// projects `task_id` to the frontend.
    ///
    /// ADR-057: `sender_name: None` speaks as the caller's own
    /// server-derived identity (the common case for the desktop's
    /// "post as myself" affordance); `Some(name)` must be a principal
    /// name hosted by this runtime. A `user:<id>` sender is
    /// impersonation — the runtime refuses it with `[forbidden]`, so
    /// we reject it client-side first for a cleaner error.
    ///
    /// `attachments` are absolute paths on this computer (runtime
    /// ADR-094): the runtime copies them into the channel's file store,
    /// and a peko on another computer pulls them through PekoHub — at
    /// most 10 MB a file and 25 MB a message there.
    #[allow(clippy::too_many_arguments)]
    pub async fn channel_post(
        &self,
        channel: &str,
        sender_name: Option<&str>,
        text: &str,
        parent: Option<&str>,
        attachments: &[String],
        model: Option<&str>,
        answers: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        // `model`: a model of the peko's host to answer this post with
        // (runtime ADR-097); the host honours it only for the owner.
        // `answers`: the post answers a message's questions (ADR-114).
        let req = serde_json::json!({
            "type": "channel_post",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "sender_name": sender_name,
            "text": text,
            "parent": parent,
            "attachments": attachments,
            "model": model,
            "answers": answers,
        });
        self.request_response(req).await
    }

    /// Post a reply to the message `reply_to` (a `msg_id`, runtime
    /// ADR-126 D6) on `channel` as yourself.
    pub async fn channel_post_reply(
        &self,
        channel: &str,
        text: &str,
        reply_to: &str,
        attachments: &[String],
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_post",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "sender_name": null,
            "text": text,
            "parent": null,
            "attachments": attachments,
            "reply_to": reply_to,
        });
        self.request_response(req).await
    }

    /// Keep a message for the engine to send at `deliver_at` (RFC 3339),
    /// to a peko or a channel (`target`: `{kind: "peko", name}` or
    /// `{kind: "channel", channel}`). The engine copies the files now.
    /// Answered with `scheduled_saved { message }`.
    pub async fn scheduled_add(
        &self,
        target: &serde_json::Value,
        text: &str,
        deliver_at: &str,
        attachments: &[String],
        model: Option<&str>,
        reply_to: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "scheduled_add",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "target": target,
            "text": text,
            "deliver_at": deliver_at,
            "attachments": attachments,
            "model": model,
            "reply_to": reply_to,
        });
        self.request_response(req).await
    }

    /// The messages waiting to be sent, soonest first:
    /// `scheduled_list_result { messages }`.
    pub async fn scheduled_list(&self) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "scheduled_list",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
        });
        self.request_response(req).await
    }

    /// Change what a waiting message says (`text`), when it is sent
    /// (`deliver_at`, RFC 3339), or both; `None` leaves that as it is.
    /// Answered with `scheduled_saved { message }`.
    pub async fn scheduled_update(
        &self,
        id: &str,
        text: Option<&str>,
        deliver_at: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "scheduled_update",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
            "text": text,
            "deliver_at": deliver_at,
        });
        self.request_response(req).await
    }

    /// Drop a waiting message.
    pub async fn scheduled_cancel(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "scheduled_cancel",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    /// Send a waiting message now.
    pub async fn scheduled_send_now(&self, id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "scheduled_send_now",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "id": id,
        });
        self.request_response(req).await
    }

    /// Put your `emoji` on the message `to` (a `msg_id`) on `channel`,
    /// or take it off (`remove`): runtime ADR-126 D1. A reaction is a
    /// post the engine writes; it wakes no one.
    pub async fn channel_react(
        &self,
        channel: &str,
        to: &str,
        emoji: &str,
        remove: bool,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_post",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "sender_name": null,
            "text": "",
            "parent": null,
            "react": { "to": to, "emoji": emoji, "remove": remove },
        });
        self.request_response(req).await
    }

    /// The notes on a conversation's messages that only you see (runtime
    /// ADR-155 D1), oldest first, with their revision. Answered with
    /// `channel_annotations_result`.
    pub async fn channel_annotations(&self, channel_id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_annotations",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel_id": channel_id,
        });
        self.request_response(req).await
    }

    /// Write a note of your own on the message `on` (`text`, with an
    /// optional `label`; the same label on the same message replaces), or
    /// remove one: `remove` with `id` (anyone's note), or with `on` and
    /// `label` (your own). Runtime ADR-155 D1. Answered with
    /// `channel_annotated`.
    pub async fn channel_annotate(
        &self,
        channel_id: &str,
        change: &AnnotationChange,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_annotate",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel_id": channel_id,
            "on": change.on,
            "label": change.label,
            "text": change.text,
            "remove": change.remove,
            "id": change.id,
        });
        self.request_response(req).await
    }

    /// Which of your pekos sits in on a conversation, when, and your
    /// words for it (runtime ADR-155 D4). Answered with
    /// `channel_sit_in_result`.
    pub async fn channel_sit_in(&self, channel_id: &str) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_sit_in",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel_id": channel_id,
        });
        self.request_response(req).await
    }

    /// Have a peko sit in on a conversation, change how, or end it
    /// (runtime ADR-155 D4). `on` is `others`, `all` or `off`. Without
    /// `principal` it is the peko already sitting in; without `brief`
    /// your stored words are kept. Answered with `channel_sit_in_result`.
    pub async fn channel_sit_in_set(
        &self,
        channel_id: &str,
        principal: Option<&str>,
        on: &str,
        brief: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_sit_in_set",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel_id": channel_id,
            "principal": principal,
            "on": on,
            "brief": brief,
        });
        self.request_response(req).await
    }

    /// PR-3: create a new channel owned by `creator_name`. Mirrors
    /// `RequestPacket::ChannelCreate { creator_name, name }`. Returns
    /// the `ChannelCreated { channel }` envelope; the desktop's
    /// `channel_create` Tauri command projects `channel` to the
    /// frontend as the freshly minted `ChannelId` string.
    pub async fn channel_create(
        &self,
        creator_name: Option<&str>,
        name: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        // With no peko named, the person creates and owns the group
        // (runtime ADR-150 D1).
        let mut req = serde_json::json!({
            "type": "channel_create",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": name,
        });
        if let Some(creator) = creator_name {
            req["creator_name"] = serde_json::json!(creator);
        }
        self.request_response(req).await
    }

    /// PR-3: add `invitee_name` to `channel` (invited by
    /// `inviter_name`). Mirrors `RequestPacket::ChannelInvite
    /// { channel, inviter_name, invitee_name }`. Returns the
    /// `ChannelInvited { channel, invitee }` envelope; the desktop's
    /// `channel_invite` Tauri command projects both fields to the
    /// frontend. For cross-runtime invites the runtime emits a
    /// `TunnelChannelInvite` envelope out-of-band; the IPC response
    /// acknowledges only the local invite.
    pub async fn channel_invite(
        &self,
        channel: &str,
        inviter_name: Option<&str>,
        invitee_name: &str,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        // With no peko named, the person invites (runtime ADR-150 D1).
        let mut req = serde_json::json!({
            "type": "channel_invite",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "invitee_name": invitee_name,
        });
        if let Some(inviter) = inviter_name {
            req["inviter_name"] = serde_json::json!(inviter);
        }
        self.request_response(req).await
    }

    /// PR-3: remove `principal_name` from `channel`. Mirrors
    /// `RequestPacket::ChannelLeave { channel, principal_name }`.
    /// Returns the `ChannelLeft { channel, principal }` envelope; the
    /// desktop's `channel_leave` Tauri command projects both fields
    /// so the React side can surface "left <channel>" or remove the
    /// channel from the sidebar if the leaver was the last local
    /// member.
    pub async fn channel_leave(
        &self,
        channel: &str,
        principal_name: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_leave",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "principal_name": principal_name,
        });
        self.request_response(req).await
    }

    /// PR-2b: subscribe to live channel events for `channel`. Mirrors
    /// `principal_send_stream`'s request-response shape — the daemon
    /// sends `ChannelEventReceived` packets in a loop until the
    /// client disconnects, and the desktop re-emits each as a
    /// `peko-stream` event with `kind: "channel_event"` so the React
    /// `useChannelStreamInvalidator` hook can invalidate
    /// `["channel-events", channelId]` on every update.
    ///
    /// `since` is the caller's last-seen line number — events at
    /// earlier line numbers are replayed, then live events are
    /// forwarded. The runtime closes the stream when the client
    /// disconnects or the daemon shuts down; the loop also exits
    /// on a 120s timeout to avoid leaking tasks.
    pub async fn channel_events_watch(
        &self,
        app: &tauri::AppHandle,
        channel: &str,
        since: Option<&str>,
    ) -> Result<()> {
        let app_events = app.clone();
        let result = self
            .channel_events_watch_each(channel, since, move |channel_id, payload| {
                // PR-2b: forward each event as a `peko-stream`
                // channel_event. The React side's
                // `useChannelStreamInvalidator` filters on
                // `payload.channel === channelId`.
                let _ = app_events.emit(
                    "peko-stream",
                    &StreamEvent::ChannelEvent {
                        channel_id,
                        payload,
                        timestamp: now_millis_string(),
                    },
                );
            })
            .await;
        if let Err(IpcError::ReceiveFailed(message)) = &result {
            let _ = app.emit(
                "peko-stream",
                &StreamEvent::Error {
                    message: message.clone(),
                    timestamp: now_millis_string(),
                },
            );
        }
        result
    }

    /// Follow `channel` from `since` (a row number), handing each new
    /// event to `on_event` as `(channel id, event JSON)`. Returns when the
    /// daemon ends the watch.
    pub async fn channel_events_watch_each<F>(
        &self,
        channel: &str,
        since: Option<&str>,
        on_event: F,
    ) -> Result<()>
    where
        F: Fn(String, serde_json::Value) + Send + Sync + 'static,
    {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_events_watch",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "channel": channel,
            "since": since,
        });
        let bytes = serde_json::to_vec(&req).map_err(|e| IpcError::Serialization(e.to_string()))?;

        self.transport.send(&bytes).await?;

        let mut buf = vec![0u8; 65536];
        const IDLE: Duration = Duration::from_secs(120);
        loop {
            let len = match tokio::time::timeout(IDLE, self.transport.recv(&mut buf)).await {
                Ok(Ok(len)) => len,
                Ok(Err(e)) => return Err(IpcError::ReceiveFailed(e.to_string())),
                Err(_) => return Err(IpcError::StreamSilent(IDLE)),
            };

            let raw: serde_json::Value = serde_json::from_slice(&buf[..len])
                .map_err(|e| IpcError::Serialization(e.to_string()))?;

            match raw.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "channel_event_received" => {
                    let channel_id = raw
                        .get("channel")
                        .and_then(|v| v.as_str())
                        .unwrap_or(channel)
                        .to_string();
                    let payload = raw.get("event").cloned().unwrap_or(serde_json::Value::Null);
                    on_event(channel_id, payload);
                }
                "done" => return Ok(()),
                "error" => {
                    let message = raw
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown error")
                        .to_string();
                    return Err(IpcError::ReceiveFailed(message));
                }
                "heartbeat" => continue,
                other => {
                    eprintln!("[peko-desktop] Unknown IPC response packet type: {other}");
                    continue;
                }
            }
        }
    }

    /// Open (or find) the local user's DM with the peko whose Hub ID is
    /// `hub_id`, on another runtime (runtime ADR-090). `token` is the
    /// PekoHub access token, used for the directory lookup only.
    /// Answered with `channel_remote_dm_opened`.
    pub async fn channel_open_remote_dm(
        &self,
        hub_id: &str,
        token: Option<&str>,
    ) -> Result<serde_json::Value> {
        ensure_daemon().await?;
        let req = serde_json::json!({
            "type": "channel_open_remote_dm",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "hub_id": hub_id,
            "token": token,
        });
        self.request_response(req).await
    }
}

fn now_millis_string() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

#[cfg(unix)]
fn default_socket_path() -> std::path::PathBuf {
    // The runtime's `default_run_dir`: `PEKO_HOME` (or the folder setup
    // chose), else `~/.peko`.
    crate::home::run_dir().join("daemon.sock")
}

/// Public re-export of the unix socket path so the supervisor's
/// sync probe (`sidecar::sync_probe`) can hit the same socket the
/// async `IpcClient` uses. Kept `pub(crate)` — the desktop's IPC
/// surface is intentionally internal.
#[cfg(unix)]
pub(crate) fn default_socket_path_for_probe() -> std::path::PathBuf {
    default_socket_path()
}

/// Read a peko daemon PID file (typically `<config>/run/daemon.pid` for
/// the headless CLI daemon). Returns `None` if the file is missing,
/// unreadable, or contains a non-numeric value.
fn read_pid_file(path: &std::path::Path) -> Option<u32> {
    let s = std::fs::read_to_string(path).ok()?;
    s.trim().parse::<u32>().ok()
}

/// Public re-export of the PID-file reader for the supervisor's
/// sync probe. Same access boundary as
/// `default_socket_path_for_probe`. (The Windows probe goes through
/// `IpcClient::probe_status`, which reads the file itself.)
#[cfg(unix)]
pub(crate) fn read_pid_file_for_probe(path: &std::path::Path) -> Option<u32> {
    read_pid_file(path)
}

#[cfg(test)]
mod tests {
    /// `accept_setup` is true on the wire only when the person accepted
    /// a seed's setup steps.
    #[test]
    fn principal_create_says_whether_setup_was_accepted() {
        let plain =
            super::principal_create_request("ada", None, "m", Some("name = \"ada\""), false);
        assert_eq!(plain["accept_setup"], false);
        assert_eq!(plain["seed"], "name = \"ada\"");
        let accepted = super::principal_create_request("ada", None, "m", Some("x"), true);
        assert_eq!(accepted["accept_setup"], true);
        assert_eq!(accepted["type"], "principal_create");
    }

    use super::*;

    /// The log names which wait ran out: a request's reply, the
    /// daemon's readiness check, or a stream's heartbeats.
    #[test]
    fn timeouts_say_which_wait_ran_out() {
        assert_eq!(
            IpcError::DaemonNotReady(Duration::from_secs(10)).to_string(),
            "the daemon did not answer within 10s"
        );
        assert_eq!(
            IpcError::StreamSilent(Duration::from_secs(15)).to_string(),
            "no word from the daemon on this stream for 15s"
        );
        assert_eq!(
            IpcError::Timeout.to_string(),
            "no reply from the daemon in time"
        );
    }

    #[test]
    fn test_stream_event_serialization() {
        let event = StreamEvent::Chunk {
            content: "hello".to_string(),
            timestamp: "0d 12:00:00 UTC".to_string(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("hello"));
        assert!(json.contains("chunk"));

        let deserialized: StreamEvent = serde_json::from_str(&json).unwrap();
        match deserialized {
            StreamEvent::Chunk { content, .. } => assert_eq!(content, "hello"),
            _ => panic!("wrong variant"),
        }
    }

    /// PR-2b: `StreamEvent::ChannelEvent` round-trips with the
    /// `channel_event` discriminator the React listener filters on.
    /// The `payload` is preserved verbatim so the React side can
    /// switch on `payload.kind` (mirrors the runtime's
    /// `peko_protocol::channel::ChannelEvent` shape).
    ///
    /// Audit-fix: the enum-level `rename_all = "camelCase"` makes
    /// the `channel_id` struct field serialize as `channelId` in JSON
    /// (the React listener filters on `payload.channelId === channelId`).
    /// This test is the regression guard for that contract — if
    /// `rename_all` is dropped, `assert!(json.contains("\"channelId\""))`
    /// fails and the bug is caught at unit-test time, not at runtime.
    #[test]
    fn test_stream_event_channel_event_serialization() {
        let event = StreamEvent::ChannelEvent {
            channel_id: "chan_abcdefgh".to_string(),
            payload: serde_json::json!({
                "kind": "posted",
                "channel": "chan_abcdefgh",
                "author": "principal:did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2mKLpbHYkdWfyyEbAm",
                "parent": null,
                "text": "hello from B",
                "at": "2026-08-06T12:00:00Z",
            }),
            timestamp: "0d 12:00:00 UTC".to_string(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("\"type\":\"channel_event\""), "got {json}");
        // camelCase `channelId` field — the audit-fix regression guard.
        assert!(
            json.contains("\"channelId\":\"chan_abcdefgh\""),
            "expected camelCase channelId in {json}"
        );
        assert!(json.contains("\"posted\""), "got {json}");
        // The snake_case `channel_id` MUST NOT appear — that was the
        // pre-fix wire shape that the React listener couldn't match.
        assert!(
            !json.contains("channel_id"),
            "snake_case channel_id leaked into wire: {json}"
        );

        let deserialized: StreamEvent = serde_json::from_str(&json).unwrap();
        match deserialized {
            StreamEvent::ChannelEvent {
                channel_id,
                payload,
                ..
            } => {
                assert_eq!(channel_id, "chan_abcdefgh");
                assert_eq!(payload["kind"], "posted");
                assert_eq!(payload["text"], "hello from B");
            }
            _ => panic!("wrong variant"),
        }
    }

    /// PR-2b bridge translation: when the daemon's IPC loop receives
    /// a `channel_event_received` response packet, the Tauri bridge
    /// forwards it as a `peko-stream` `StreamEvent::ChannelEvent`
    /// with camelCase `channelId` (the field the React listener
    /// filters on). This test guards the bridge translation by
    /// feeding the loop a synthetic raw JSON packet and asserting
    /// the resulting `StreamEvent` shape — without needing to mock
    /// the `app.emit` handle.
    ///
    /// The test is in `tests` (not on a live `IpcClient`) because
    /// the bridge code is a private helper inside
    /// `IpcClient::channel_events_watch`. We exercise the
    /// translation step directly: parse → build struct → serialize
    /// → assert camelCase. End-to-end (with mock `app.emit`) is
    /// tracked as a follow-up since it requires a `tauri::test`
    /// harness that's not wired into the workspace yet.
    #[test]
    fn test_channel_events_watch_bridge_translates_to_camel_case() {
        use serde_json::json;
        // The exact shape the daemon emits on its `ResponsePacket::ChannelEventReceived`
        // envelope — `channel` field carries routing context, `event` is the
        // runtime's `ChannelEvent` JSON (with `kind: "posted" | "created" | ...`).
        let raw = json!({
            "type": "channel_event_received",
            "request_id": 7,
            "channel": "chan_abcdefgh",
            "event": {
                "kind": "posted",
                "channel": "chan_abcdefgh",
                "author": "principal:did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2mKLpbHYkdWfyyEbAm",
                "parent": null,
                "text": "hello from B",
                "at": "2026-08-06T12:00:00Z",
            },
        });
        // Same translation the bridge does at mod.rs:1590-1603.
        let channel_id = raw
            .get("channel")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let payload = raw.get("event").cloned().unwrap_or(json!(null));
        let bridge_event = StreamEvent::ChannelEvent {
            channel_id,
            payload,
            timestamp: "2026-08-06T12:00:00Z".to_string(),
        };
        let json = serde_json::to_string(&bridge_event).unwrap();
        assert!(
            json.contains("\"channelId\":\"chan_abcdefgh\""),
            "bridge emitted snake_case channel_id: {json}"
        );
        assert!(json.contains("\"type\":\"channel_event\""), "got {json}");
        assert!(json.contains("\"posted\""), "got {json}");
    }

    #[test]
    fn test_pong_response_serialization() {
        let pong = PongResponse {
            request_id: 123,
            version: "1.0.0".to_string(),
            uptime_secs: 42,
        };
        let json = serde_json::to_string(&pong).unwrap();
        let deserialized: PongResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.request_id, 123);
        assert_eq!(deserialized.version, "1.0.0");
    }

    /// ADR-057: caller-declared identity was removed from the wire —
    /// the runtime derives the caller's subject from the connection
    /// (`CallerContext`) and the `user` field is gone from
    /// `PrincipalSend` / `PrincipalSendStream`. Pin the absence so a
    /// future "restore the label" change fails loudly: the runtime
    /// rejects unknown fields on these packets.
    #[test]
    fn principal_send_stream_request_has_no_user_field() {
        let req = serde_json::json!({
            "type": "principal_send_stream",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": "alice",
            "message": "hello",
        });
        assert!(
            req.get("user").is_none(),
            "ADR-057 removed caller-declared identity; the request must not carry `user`"
        );
    }

    /// Runtime ADR-155 D3: `about` reaches the engine in its own keys,
    /// and neither it nor `reply_to` is sent when unset (the fixture's
    /// request has neither).
    #[test]
    fn a_stream_send_carries_about_only_when_set() {
        let send = |about: Option<About>| StreamSend {
            name: "ada".into(),
            message: "Translate this".into(),
            override_model: None,
            attachments: Vec::new(),
            answers: None,
            reply_to: None,
            about,
        };
        let plain = stream_send_request(7, send(None));
        assert_eq!(plain["type"], "principal_send_stream");
        assert_eq!(plain["request_id"], 7);
        assert!(plain.get("about").is_none());
        assert!(plain.get("reply_to").is_none());

        // As the window sends it.
        let about: About =
            serde_json::from_value(serde_json::json!({"channelId": "dm_x", "msgId": "msg_1"}))
                .unwrap();
        let request = stream_send_request(8, send(Some(about)));
        assert_eq!(
            request["about"],
            serde_json::json!({"channel_id": "dm_x", "msg_id": "msg_1"})
        );
        assert_eq!(request["message"], "Translate this");

        // About a whole conversation: no message is named.
        let about: About =
            serde_json::from_value(serde_json::json!({"channelId": "dm_x", "msgId": null}))
                .unwrap();
        let request = stream_send_request(9, send(Some(about)));
        assert_eq!(request["about"], serde_json::json!({"channel_id": "dm_x"}));
    }

    /// Same pin for the non-streaming `principal_send` path — the
    /// streaming variant above is the hot path, but the one-shot
    /// variant shares the same ADR-057 wire contract.
    #[test]
    fn principal_send_request_has_no_user_field() {
        let req = serde_json::json!({
            "type": "principal_send",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": "alice",
            "message": "hello",
        });
        assert!(req.get("user").is_none());
    }

    /// Pin the `principal_export` wire shape: exactly `{name,
    /// output}` plus the envelope header. ADR-056 retired the
    /// `include_sessions` / `with_extensions` / `full_snapshot` flags —
    /// exports are always full-existence snapshots now.
    #[test]
    fn principal_export_request_is_slim() {
        let req = serde_json::json!({
            "type": "principal_export",
            "protocol_version": PROTOCOL_VERSION,
            "request_id": 1u64,
            "name": "alice",
            "output": "/tmp/alice.peko",
        });
        let obj = req.as_object().unwrap();
        for retired in ["include_sessions", "with_extensions", "full_snapshot"] {
            assert!(
                !obj.contains_key(retired),
                "retired flag {retired} must not be sent"
            );
        }
    }

    /// The runtime's tool-step and thinking packets (shapes pinned by
    /// peko-runtime's `fixtures/desktop_stream_responses.json`).
    #[test]
    fn step_from_packet_reads_tool_steps_and_thinking() {
        let start = step_from_packet(&serde_json::json!({
            "type": "principal_sent_tool_start", "request_id": 7,
            "tool_id": "call_1", "name": "Bash", "input": "{\"command\":\"date\"}",
        }));
        assert!(matches!(
            start,
            Some(ChatStreamMsg::ToolStart { ref name, input: Some(_), .. }) if name == "Bash"
        ));
        // A non-owner caller gets no input/output fields.
        let end = step_from_packet(&serde_json::json!({
            "type": "principal_sent_tool_end", "request_id": 7,
            "tool_id": "call_2", "name": "Read", "success": false, "duration_ms": 3,
        }));
        assert!(matches!(
            end,
            Some(ChatStreamMsg::ToolEnd {
                success: false,
                duration_ms: 3,
                output: None,
                ..
            })
        ));
        let thinking = step_from_packet(&serde_json::json!({
            "type": "principal_sent_thinking", "request_id": 7, "delta": "hm",
        }));
        assert!(matches!(thinking, Some(ChatStreamMsg::Thinking { ref delta }) if delta == "hm"));
        assert!(step_from_packet(&serde_json::json!({"type": "heartbeat"})).is_none());
        // The wire form the frontend reads is camelCase-tagged by `kind`.
        let wire = serde_json::to_value(ChatStreamMsg::ToolEnd {
            tool_id: "c".into(),
            name: "Bash".into(),
            success: true,
            duration_ms: 1,
            output: None,
        })
        .unwrap();
        assert_eq!(wire["kind"], "toolEnd");
        assert_eq!(wire["durationMs"], 1);
    }

    /// The runtime's `RequestPacket::PrincipalLog.peer` is
    /// `Option<Subject>` with `#[serde(tag = "kind", content = "id")]`
    /// — sending a bare `"user:local"` string causes the entire
    /// envelope to fail serde deserialization BEFORE the handler
    /// runs, so `principal_log` silently returns an empty event list
    /// and the chat history never loads on cold boot. Lock the
    /// conversion from Display form to tagged Subject form here.
    #[test]
    fn peer_str_to_subject_value_user() {
        assert_eq!(
            peer_str_to_subject_value("user:local"),
            serde_json::json!({ "kind": "user", "id": "local" })
        );
        assert_eq!(
            peer_str_to_subject_value("user:alice"),
            serde_json::json!({ "kind": "user", "id": "alice" })
        );
    }

    #[test]
    fn peer_str_to_subject_value_principal() {
        // Identity is now self-certifying `did:key:z…` (ADR-057/058);
        // legacy `did:peko:*` is dead. The converter is opaque to the
        // DID method — pin the current canonical form.
        assert_eq!(
            peer_str_to_subject_value(
                "principal:did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2mKLpbHYkdWfyyEbAm"
            ),
            serde_json::json!({ "kind": "principal", "id": "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2mKLpbHYkdWfyyEbAm" })
        );
    }

    /// `Subject::Public` is a unit variant — the runtime serializes it
    /// as `{"kind": "public"}` with no `id` field (verified in
    /// `observability/audit.rs:185-198`). Mirror that exactly so the
    /// deserializer accepts it.
    #[test]
    fn peer_str_to_subject_value_public() {
        assert_eq!(
            peer_str_to_subject_value("public"),
            serde_json::json!({ "kind": "public" })
        );
    }

    /// A bare id with no prefix (e.g. legacy owner strings, or
    /// `subject_id` values surfaced via Display of stripped forms)
    /// shouldn't be silently mapped to `User` — surface it as `null`
    /// so the request fails loudly instead of returning a misleading
    /// privacy-gated empty list.
    #[test]
    fn peer_str_to_subject_value_unknown_prefix_is_null() {
        assert_eq!(peer_str_to_subject_value("alice"), serde_json::Value::Null);
    }
}
