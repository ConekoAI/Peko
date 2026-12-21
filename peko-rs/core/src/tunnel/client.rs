//! Tunnel Client — WebSocket Connection to PekoHub
//!
//! Manages the outbound WebSocket tunnel: connection, authentication,
//! heartbeat, request dispatch, and automatic reconnection with backoff.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signer, SigningKey};
use futures::{SinkExt, StreamExt};
use rand::Rng;
use tokio::sync::{mpsc, RwLock};
use tokio::time::{interval, timeout};
use tokio_tungstenite::{
    client_async_tls_with_config, connect_async_tls_with_config,
    tungstenite::client::IntoClientRequest, tungstenite::Message, Connector,
};
use tracing::{debug, error, info, trace, warn};

use super::backoff::ExponentialBackoff;
use super::credential::{PekoHubCredential, TunnelTlsConfig};
use super::link::router::{Handler, Router, RouterConfig};
use super::protocol::TunnelMessage;
use super::proxy::{self, ProxyRules, Route};
use super::seal::Sealer;

/// Errors that can occur in the tunnel client
#[derive(Debug, thiserror::Error)]
pub enum TunnelError {
    #[error("WebSocket error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("Connection closed unexpectedly")]
    Closed,
    #[error("Authentication failed: {0}")]
    AuthFailed(String),
    #[error("Invalid message received: {0}")]
    InvalidMessage(String),
    #[error("Heartbeat timeout")]
    HeartbeatTimeout,
    #[error("PekoHub did not answer within {0:?} while {1}")]
    Timeout(Duration, &'static str),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Proxy(String),
}

/// Default size of the outbound tunnel message buffer. A fast producer
/// will get `try_send` errors once this limit is reached instead of
/// growing memory without bound.
pub const TUNNEL_OUTBOUND_BUFFER_SIZE: usize = 1024;

/// Default number of consecutive heartbeats that may be sent without an
/// acknowledgement before the tunnel treats the connection as dead.
/// Timeout = (max_missed + 1) * heartbeat_interval.
pub const DEFAULT_MAX_MISSED_HEARTBEATS: u32 = 3;

/// How long one step of connecting may take before the attempt is given
/// up and tried again: opening the WebSocket (TCP, TLS, the upgrade) and
/// each handshake frame sent. Without it a connection that opens and then
/// goes silent held the reconnect loop for good: the engine kept a socket
/// to PekoHub that never became a tunnel, its router said PekoHub was
/// down, and nothing it sent to the person's other computers left.
pub const HANDSHAKE_STEP_TIMEOUT: Duration = Duration::from_secs(20);

/// After a network change, how long to let it settle before checking
/// the connection: one change is often heard more than once.
const NETWORK_SETTLE: Duration = Duration::from_millis(2500);

/// After a network change, how long PekoHub has to answer a heartbeat
/// before the connection counts as gone the old way and is replaced.
const NETWORK_DOUBT: Duration = Duration::from_secs(5);

/// Length of a Hub challenge nonce: 32 random bytes in base64url without
/// padding (PekoHub `CHALLENGE_NONCE_BYTES`).
const CHALLENGE_NONCE_CHARS: usize = 43;

/// Whether `nonce` has the shape of a Hub challenge: exactly
/// [`CHALLENGE_NONCE_CHARS`] base64url characters. The alphabet has no
/// `.`, so no JWS signing input (nor any other pre-image this runtime's
/// key signs) passes.
fn is_hub_challenge(nonce: &str) -> bool {
    nonce.len() == CHALLENGE_NONCE_CHARS
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Handle to an active tunnel connection, used to send responses back to PekoHub.
#[derive(Clone, Debug)]
pub struct TunnelHandle {
    tx: mpsc::Sender<TunnelMessage>,
}

impl TunnelHandle {
    /// Create a new handle from a sender (test-only).
    #[cfg(test)]
    pub fn new(tx: mpsc::Sender<TunnelMessage>) -> Self {
        Self { tx }
    }

    /// A handle onto the router's queue (ADR-125).
    pub(crate) fn from_sender(tx: mpsc::Sender<TunnelMessage>) -> Self {
        Self { tx }
    }

    /// Send a message through the tunnel.
    ///
    /// Returns an error immediately if the outbound buffer is full or the
    /// channel has been closed.
    pub fn send(&self, msg: TunnelMessage) -> anyhow::Result<()> {
        self.tx
            .try_send(msg)
            .map_err(|e| anyhow::anyhow!("Tunnel send failed: {e}"))
    }

    /// Returns true if the underlying channel has been closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Send a proxied response back to PekoHub
    pub fn send_response(&self, request_id: String, payload: Vec<u8>) -> anyhow::Result<()> {
        self.send(TunnelMessage::ProxiedResponse {
            request_id,
            payload,
        })
    }

    /// Send a streaming chunk back to PekoHub
    pub fn send_stream_chunk(
        &self,
        request_id: String,
        seq: u32,
        payload: Vec<u8>,
    ) -> anyhow::Result<()> {
        self.send(TunnelMessage::StreamChunk {
            request_id,
            seq,
            payload,
        })
    }

    /// Send a stream end marker back to PekoHub
    pub fn send_stream_end(&self, request_id: String) -> anyhow::Result<()> {
        self.send(TunnelMessage::StreamEnd { request_id })
    }

    /// Send a per-iteration boundary marker on the streaming channel.
    /// PekoHub re-projects this into an SSE `event: iteration` line so
    /// web chat can break assistant text into one bubble per
    /// agentic iteration and show a "thinking" indicator while
    /// awaiting the next iteration's first token.
    pub fn send_stream_iteration(&self, request_id: String, iteration: u32) -> anyhow::Result<()> {
        self.send(TunnelMessage::StreamIteration {
            request_id,
            iteration,
        })
    }
}

/// Shared state for the tunnel client
struct TunnelState {
    /// Last heartbeat sequence number sent
    heartbeat_seq: u64,
    /// Last heartbeat sequence acknowledged
    last_ack_seq: u64,
    /// Missed heartbeat count
    missed_heartbeats: u32,
    /// Whether the tunnel is authenticated and ready
    ready: bool,
    /// Heartbeat interval from server
    heartbeat_interval_secs: u32,
}

/// How often the tunnel tries again once it has signalled the degraded
/// state: PekoHub may be down for hours, and a server nobody is logged
/// in to must come back when it does.
pub const DEGRADED_RETRY: std::time::Duration = std::time::Duration::from_mins(5);

/// Default maximum reconnect attempts before signalling the degraded state.
/// With the default backoff (steps of 1/2/4/.../60s, each jittered to half
/// to all of the step), 50 attempts take roughly 22–45 minutes of retries.
pub const DEFAULT_MAX_RECONNECT_ATTEMPTS: u32 = 50;

/// Health/status update emitted by the tunnel client after each connection
/// attempt. The owner (`AppState`) consumes these to keep its view of
/// tunnel health in sync, and ultimately to surface `peko daemon status`.
///
/// Issue #8: prior to this, the tunnel client had no way to tell the rest
/// of the daemon that it had failed repeatedly, so `deamon status` could
/// always report "connected" even after PekoHub went away.
#[derive(Debug, Clone)]
pub enum TunnelStatusUpdate {
    /// A connection was just established successfully.
    Connected,
    /// A connection attempt just failed; the client will keep retrying.
    /// `attempts` is the running count of consecutive failures.
    /// `last_error` is the error string from the latest attempt.
    Disconnected { attempts: u32, last_error: String },
    /// The reconnect-attempt cap was hit. The client has stopped retrying.
    /// `attempts` equals the cap; `last_error` is the final error.
    /// After this, `peko daemon status --json` reports `tunnel.state == "degraded"`.
    Degraded { attempts: u32, last_error: String },
}

/// Tunnel client that maintains a persistent WebSocket connection to PekoHub.
pub struct TunnelClient {
    hub_url: String,
    credential: PekoHubCredential,
    /// The runtime identity key (ADR-081 D2): signs the hello and the
    /// challenge acknowledgement for `credential.runtime_id`.
    signing_key: Arc<SigningKey>,
    backoff: ExponentialBackoff,
    state: Arc<RwLock<TunnelState>>,
    /// Maximum number of consecutive reconnect attempts before giving up
    /// (issue #8: avoids infinite retry loop when PekoHub is permanently down).
    max_reconnect_attempts: u32,
    /// Maximum consecutive heartbeats that may go unacknowledged before the
    /// connection is treated as dead.
    max_missed_heartbeats: u32,
    /// How long one step of connecting may take ([`HANDSHAKE_STEP_TIMEOUT`]).
    handshake_timeout: Duration,
    /// Which proxy, if any, the connection to PekoHub goes through: the
    /// one runtime HTTP uses.
    proxy_rules: Arc<ProxyRules>,
    /// Optional callback for receiving per-iteration status updates
    /// (`Connected` / `Disconnected` / `Degraded`). Used by `AppState::start_tunnel`
    /// to keep the daemon's view of tunnel health in sync and to mark the
    /// daemon as degraded when the reconnect cap is hit (issue #8).
    on_status: Option<
        Arc<
            dyn Fn(TunnelStatusUpdate) -> Pin<Box<dyn std::future::Future<Output = ()> + Send>>
                + Send
                + Sync,
        >,
    >,
    /// ADR-125: seals what goes out, chooses each frame's path (a direct
    /// link or this connection), and opens what comes in. It owns the
    /// queue every handle sends into and outlives each connection.
    router: Router,
    /// The router's frames for PekoHub. Guarded by a mutex so each
    /// connection's write loop can take it while connected; on reconnect
    /// the next write loop drains what accumulated while disconnected.
    hub_rx: Arc<tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>>,
    /// ADR-110: this runtime's key statement rides `runtime_hello`.
    sealer: Option<Arc<Sealer>>,
}

/// Aborts its tasks when dropped.
struct AbortOnDrop(Vec<tokio::task::AbortHandle>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

impl TunnelClient {
    /// Create a new tunnel client with the default reconnect cap.
    /// `signing_key` must be the key behind `credential.runtime_id`.
    #[must_use]
    pub fn new(credential: PekoHubCredential, signing_key: Arc<SigningKey>) -> Self {
        Self::new_with_options(credential, signing_key, DEFAULT_MAX_RECONNECT_ATTEMPTS)
    }

    /// Create a new tunnel client with a custom reconnect-attempt cap.
    #[must_use]
    pub fn new_with(
        credential: PekoHubCredential,
        signing_key: Arc<SigningKey>,
        max_reconnect_attempts: u32,
    ) -> Self {
        Self::new_with_options(credential, signing_key, max_reconnect_attempts)
    }

    fn new_with_options(
        credential: PekoHubCredential,
        signing_key: Arc<SigningKey>,
        max_reconnect_attempts: u32,
    ) -> Self {
        let hub_url = credential.url.clone();
        let (router, hub_rx) = Router::new(RouterConfig {
            runtime_id: credential.runtime_id.clone(),
            signing_key: Arc::clone(&signing_key),
            sealer: None,
            devices: None,
            policy: None,
            network: crate::common::types::config::NetworkConfig::default(),
            links_path: None,
        });
        Self {
            hub_url,
            credential,
            signing_key,
            backoff: ExponentialBackoff::default_tunnel(),
            state: Arc::new(RwLock::new(TunnelState {
                heartbeat_seq: 0,
                last_ack_seq: 0,
                missed_heartbeats: 0,
                ready: false,
                heartbeat_interval_secs: 30,
            })),
            max_reconnect_attempts,
            max_missed_heartbeats: DEFAULT_MAX_MISSED_HEARTBEATS,
            handshake_timeout: HANDSHAKE_STEP_TIMEOUT,
            // Tests reach their own hubs on 127.0.0.1, whatever proxy
            // the machine running them has.
            proxy_rules: Arc::new(if cfg!(test) {
                ProxyRules::Fixed(hyper_util::client::proxy::matcher::Matcher::builder().build())
            } else {
                ProxyRules::System
            }),
            on_status: None,
            router,
            hub_rx: Arc::new(tokio::sync::Mutex::new(hub_rx)),
            sealer: None,
        }
    }

    /// Send and receive through `router` (ADR-125), which seals with
    /// `sealer`; `hub_rx` is the queue [`Router::new`] gave with it.
    #[must_use]
    pub fn with_router(
        mut self,
        router: Router,
        hub_rx: mpsc::Receiver<Vec<u8>>,
        sealer: Arc<Sealer>,
    ) -> Self {
        if let Some(handler) = self.router.handler() {
            router.set_handler(handler);
        }
        self.router = router;
        self.hub_rx = Arc::new(tokio::sync::Mutex::new(hub_rx));
        self.sealer = Some(sealer);
        self
    }

    /// The router this client sends through.
    #[must_use]
    pub fn router(&self) -> &Router {
        &self.router
    }

    /// Set a callback for handling proxied requests
    pub fn on_request<F, Fut>(&mut self, handler: F)
    where
        F: Fn(TunnelMessage, TunnelHandle) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let handler: Handler = Arc::new(move |msg, handle| Box::pin(handler(msg, handle)));
        self.router.set_handler(handler);
    }

    /// Set a callback for receiving per-iteration status updates
    /// (connected / disconnected / degraded). Used by `AppState` to keep
    /// the daemon's view of tunnel health in sync, and to mark the daemon
    /// as degraded once the reconnect-attempt cap is hit (issue #8).
    pub fn on_status<F, Fut>(&mut self, handler: F)
    where
        F: Fn(TunnelStatusUpdate) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        self.on_status = Some(Arc::new(move |update| Box::pin(handler(update))));
    }

    /// Get the configured reconnect-attempt cap.
    #[must_use]
    pub fn max_reconnect_attempts(&self) -> u32 {
        self.max_reconnect_attempts
    }

    /// Run the tunnel client loop. It does not return on its own.
    ///
    /// Issue #8: previously this looped unbounded, producing infinite log
    /// spam and no operator signal when PekoHub was permanently down.
    /// Each consecutive failure is counted; once the cap is reached the
    /// status callback is told `Degraded` once, with the attempt count
    /// and last error. From then on it tries again every
    /// [`DEGRADED_RETRY`], quietly: a server whose PekoHub connection was
    /// down for an hour comes back without anyone restarting the engine.
    pub async fn run(mut self) {
        self.router.start();
        let kick = self.router.hub_kick();
        let mut consecutive_failures: u32 = 0;
        loop {
            match self.connect_and_serve().await {
                Ok(()) => {
                    self.backoff.reset();
                    consecutive_failures = 0;
                    info!("Tunnel connection closed gracefully");
                    // Down until the next connection is ready, which says
                    // `Connected` itself.
                    if let Some(cb) = self.on_status.as_ref() {
                        cb(TunnelStatusUpdate::Disconnected {
                            attempts: 0,
                            last_error: "PekoHub closed the connection; reconnecting".into(),
                        })
                        .await;
                    }
                    // A Hub restart drops every runtime's tunnel at once;
                    // a random wait keeps them from all reconnecting in
                    // the same instant.
                    let delay = self.backoff.first_reconnect_delay();
                    info!("reconnecting to PekoHub in {:?}", delay);
                    // ADR-125 D6: a network change reconnects at once.
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = kick.notified() => {}
                    }
                }
                Err(e) => {
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    let err_msg = e.to_string();
                    if consecutive_failures >= self.max_reconnect_attempts {
                        // Said once, when the cap is reached. After that
                        // it keeps trying, slowly and without a log line
                        // per attempt, so the engine comes back by itself
                        // when PekoHub or the network does.
                        if consecutive_failures == self.max_reconnect_attempts {
                            error!(
                                "tunnel reconnect cap reached after {} attempts (last error: {}); \
                                 entering degraded state, trying again every {:?}",
                                consecutive_failures, err_msg, DEGRADED_RETRY
                            );
                            if let Some(cb) = self.on_status.as_ref() {
                                cb(TunnelStatusUpdate::Degraded {
                                    attempts: consecutive_failures,
                                    last_error: err_msg.clone(),
                                })
                                .await;
                            }
                        } else {
                            tracing::debug!(
                                "tunnel still unreachable (attempt {consecutive_failures}): {err_msg}"
                            );
                        }
                        tokio::select! {
                            () = tokio::time::sleep(DEGRADED_RETRY) => {}
                            () = kick.notified() => {
                                info!("the network changed; reconnecting to PekoHub now");
                                self.backoff.reset();
                            }
                        }
                        continue;
                    }
                    let delay = self.backoff.next();
                    warn!(
                        "tunnel disconnected (attempt {}/{}): {}, retrying in {:?}",
                        consecutive_failures, self.max_reconnect_attempts, err_msg, delay
                    );
                    if let Some(cb) = self.on_status.as_ref() {
                        cb(TunnelStatusUpdate::Disconnected {
                            attempts: consecutive_failures,
                            last_error: err_msg.clone(),
                        })
                        .await;
                    }
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = kick.notified() => {
                            info!("the network changed; reconnecting to PekoHub now");
                            self.backoff.reset();
                        }
                    }
                }
            }
        }
    }

    /// Run the tunnel client with a cancellation token
    pub async fn run_cancellable(self, cancel: tokio_util::sync::CancellationToken) {
        tokio::select! {
            () = self.run() => {},
            () = cancel.cancelled() => {
                info!("Tunnel client cancelled");
            }
        }
    }

    /// Attempt a single connection and serve until disconnect
    async fn connect_and_serve(&mut self) -> Result<(), TunnelError> {
        info!("Connecting to PekoHub tunnel: {}", self.hub_url);

        let parsed = reqwest::Url::parse(&self.hub_url)
            .map_err(|e| TunnelError::AuthFailed(format!("Invalid hub URL: {e}")))?;
        if parsed.scheme() != "wss" && !super::registration::plain_hub_allowed(&parsed) {
            return Err(TunnelError::AuthFailed(format!(
                "refusing to reach PekoHub at {} without TLS; register with an https:// hub ({}=1 allows plain HTTP for a test hub)",
                self.hub_url,
                super::registration::PLAIN_HUB_ENV
            )));
        }

        let connector = Self::build_tls_connector(self.credential.tls.as_ref())?;
        let req = self
            .hub_url
            .clone()
            .into_client_request()
            .map_err(|e| TunnelError::AuthFailed(format!("Invalid hub URL: {e}")))?;
        let step = self.handshake_timeout;
        // The same proxy runtime HTTP uses, if any (see `proxy`). The
        // whole opening, the proxy's part included, is one step.
        let route = self.proxy_rules.route(&parsed);
        let opening = async {
            let opened: Result<_, TunnelError> = match &route {
                Route::HttpConnect { proxy, auth } => {
                    info!("reaching PekoHub through the proxy at {proxy}");
                    let host = parsed.host_str().unwrap_or_default();
                    let port = parsed.port_or_known_default().unwrap_or(443);
                    let stream = proxy::connect_through(proxy, auth.as_ref(), host, port).await?;
                    Ok(client_async_tls_with_config(req, stream, None, Some(connector)).await?)
                }
                Route::Unsupported { proxy } => {
                    warn!(
                        "the proxy {proxy} is set, but the PekoHub tunnel can only use an \
                         HTTP proxy; connecting directly"
                    );
                    Ok(connect_async_tls_with_config(req, None, false, Some(connector)).await?)
                }
                Route::Direct => {
                    Ok(connect_async_tls_with_config(req, None, false, Some(connector)).await?)
                }
            };
            opened
        };
        let (ws_stream, response) = timeout(step, opening)
            .await
            .map_err(|_| TunnelError::Timeout(step, "opening the connection"))??;
        info!("WebSocket connected, status: {:?}", response.status());

        let (mut write, mut read) = ws_stream.split();

        // 1. Send RuntimeHello
        let hello = self.build_runtime_hello()?;
        let hello_bytes = hello
            .to_bytes()
            .map_err(|e| TunnelError::AuthFailed(format!("Failed to serialize hello: {e}")))?;
        timeout(step, write.send(Message::Binary(hello_bytes.into())))
            .await
            .map_err(|_| TunnelError::Timeout(step, "sending its hello"))?
            .map_err(TunnelError::WebSocket)?;
        debug!("Sent RuntimeHello");

        // 2. Wait for TunnelChallenge. PekoHub (issue #1) issues a
        //    server-generated nonce after verifying the hello
        //    signature + allowlist membership; we sign it and reply.
        let challenge_msg = timeout(Duration::from_secs(10), read.next())
            .await
            .map_err(|_| {
                TunnelError::AuthFailed("Timeout waiting for TunnelChallenge".to_string())
            })?
            .ok_or(TunnelError::Closed)?
            .map_err(TunnelError::WebSocket)?;

        let challenge_nonce = match decode_tunnel_message(challenge_msg)? {
            TunnelMessage::TunnelChallenge { nonce } => {
                debug!("Received TunnelChallenge");
                nonce
            }
            TunnelMessage::Disconnect { reason } => {
                return Err(TunnelError::AuthFailed(format!(
                    "PekoHub rejected connection: {reason}"
                )));
            }
            other => {
                return Err(TunnelError::AuthFailed(format!(
                    "Expected TunnelChallenge, got: {:?}",
                    other
                )));
            }
        };

        // 3. Sign the challenge nonce and send the ack. We use the
        //    base64url nonce string as the signed payload — exactly
        //    what the server verifies (server's verifyDidKeySignature
        //    is text-mode over the same bytes).
        let challenge_signature = self.sign_challenge(&challenge_nonce)?;
        let ack = TunnelMessage::TunnelChallengeAck {
            nonce: challenge_nonce,
            signature: challenge_signature,
        };
        let ack_bytes = ack
            .to_bytes()
            .map_err(|e| TunnelError::AuthFailed(format!("Failed to serialize ack: {e}")))?;
        timeout(step, write.send(Message::Binary(ack_bytes.into())))
            .await
            .map_err(|_| TunnelError::Timeout(step, "answering its challenge"))?
            .map_err(TunnelError::WebSocket)?;
        debug!("Sent TunnelChallengeAck");

        // 4. Wait for TunnelReady
        let ready_msg = timeout(Duration::from_secs(10), read.next())
            .await
            .map_err(|_| TunnelError::AuthFailed("Timeout waiting for TunnelReady".to_string()))?
            .ok_or(TunnelError::Closed)?
            .map_err(TunnelError::WebSocket)?;

        let ready = decode_tunnel_message(ready_msg)?;

        let (heartbeat_interval, community_typing) = match ready {
            TunnelMessage::TunnelReady {
                heartbeat_interval_secs,
                community_typing,
            } => {
                info!(
                    "Tunnel authenticated, heartbeat interval: {}s",
                    heartbeat_interval_secs
                );
                {
                    let mut state = self.state.write().await;
                    state.ready = true;
                    state.heartbeat_interval_secs = heartbeat_interval_secs;
                    // A new connection has missed no heartbeats. The count
                    // outlives the connection, so after one heartbeat
                    // timeout every later connection used to find it
                    // already at the limit and close the moment it was
                    // ready, until the engine restarted (found 2026-12-14:
                    // a computer behind a slow link went offline that way
                    // for hours).
                    state.missed_heartbeats = 0;
                }
                // ADR-161 D5: whether this PekoHub takes `community_typing`.
                crate::tunnel::community_typing::set_hub_takes_it(community_typing == Some(true));
                (heartbeat_interval_secs, community_typing)
            }
            TunnelMessage::Disconnect { reason } => {
                return Err(TunnelError::AuthFailed(format!(
                    "PekoHub rejected connection: {reason}"
                )));
            }
            other => {
                return Err(TunnelError::AuthFailed(format!(
                    "Expected TunnelReady, got: {:?}",
                    other
                )));
            }
        };

        // 3. Forward TunnelReady to handler so dispatcher can announce instances
        let handle = self.router.handle();
        self.router.hub_state(true);
        // Said when the connection is ready, not when it ends: a failed
        // attempt before it set the daemon's flag to false, and nothing
        // set it back for the life of this connection (found 2026-12-20:
        // a computer polled its communities every 10 s, believing itself
        // offline, after one "runtime already connected" retry).
        if let Some(cb) = self.on_status.as_ref() {
            cb(TunnelStatusUpdate::Connected).await;
        }

        if let Some(handler) = &self.router.handler() {
            handler(
                TunnelMessage::TunnelReady {
                    heartbeat_interval_secs: heartbeat_interval,
                    community_typing,
                },
                handle.clone(),
            )
            .await;
        }

        // 4. Start heartbeat + read + write loops
        let state = self.state.clone();
        let request_handler = self.router.handler();
        let max_missed = self.max_missed_heartbeats;
        let hub_rx = self.hub_rx.clone();

        // Heartbeat loop
        let heartbeat_handle_tx = self.router.handle();
        let heartbeat_state = state.clone();
        let heartbeat_handle = if heartbeat_interval == 0 {
            // Heartbeats disabled by hub configuration.
            tokio::spawn(async move { std::future::pending::<()>().await })
        } else {
            tokio::spawn(async move {
                let mut tick = interval(Duration::from_secs(heartbeat_interval as u64));
                loop {
                    tick.tick().await;
                    let seq = {
                        let mut s = heartbeat_state.write().await;
                        if s.missed_heartbeats >= max_missed {
                            error!(
                                "Heartbeat timeout after {} missed heartbeats; closing tunnel",
                                s.missed_heartbeats
                            );
                            break;
                        }
                        s.heartbeat_seq += 1;
                        s.missed_heartbeats += 1;
                        s.heartbeat_seq
                    };
                    let msg = TunnelMessage::Heartbeat { seq };
                    if heartbeat_handle_tx.send(msg).is_err() {
                        break;
                    }
                    trace!("Sent heartbeat seq={}", seq);
                }
            })
        };

        // Read loop: process incoming WebSocket messages
        let read_state = state.clone();
        let read_router = self.router.clone();
        let read_handle = tokio::spawn(async move {
            loop {
                let frame: Vec<u8> = match read.next().await {
                    Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
                    Some(Ok(Message::Text(text))) => text.as_bytes().to_vec(),
                    Some(Ok(Message::Close(frame))) => {
                        info!("WebSocket closed: {:?}", frame);
                        break;
                    }
                    Some(Ok(Message::Ping(_data))) => {
                        trace!("Received WebSocket ping");
                        let _ = handle.send(TunnelMessage::HeartbeatAck { seq: 0 });
                        continue;
                    }
                    Some(Ok(Message::Pong(_))) => {
                        trace!("Received WebSocket pong");
                        continue;
                    }
                    Some(Ok(Message::Frame(_))) => continue,
                    Some(Err(e)) => {
                        error!("WebSocket read error: {}", e);
                        break;
                    }
                    None => {
                        info!("WebSocket stream ended");
                        break;
                    }
                };
                // ADR-110/125: opened, checked and put in order by the
                // router (`direct` drops sealed frames here unopened).
                for msg in read_router.receive_from_hub(&frame).await {
                    Self::handle_incoming_message(
                        msg,
                        &read_state,
                        request_handler.as_ref(),
                        &handle,
                    )
                    .await;
                }
            }
        });

        // Write loop: send messages from internal channel to WebSocket
        // Write loop: frames the router chose PekoHub for (ADR-125 D6),
        // already sealed (ADR-110).
        let write_handle = tokio::spawn(async move {
            let mut rx = hub_rx.lock().await;
            while let Some(bytes) = rx.recv().await {
                if let Err(e) = write.send(Message::Binary(bytes.into())).await {
                    error!("WebSocket write error: {}", e);
                    break;
                }
            }
        });

        // The computer changed network (ADR-125 D6, `peko_providers::net`):
        // a proxy switched on or off means a new way to PekoHub, so this
        // connection ends and the next takes it. Otherwise ask PekoHub
        // now; a connection that went the old way and no longer answers
        // ends in seconds instead of after the missed heartbeats.
        let network_state = state.clone();
        let network_tx = self.router.handle();
        let network_rules = Arc::clone(&self.proxy_rules);
        let network_hub = parsed.clone();
        let network_handle = tokio::spawn(async move {
            let mut seen = peko_providers::net::generation();
            loop {
                peko_providers::net::changed_since(seen).await;
                // One change often shows up more than once (the OS's
                // events, then the look at the route and the proxy).
                tokio::time::sleep(NETWORK_SETTLE).await;
                seen = peko_providers::net::generation();
                if network_rules.route(&network_hub) != route {
                    info!("the proxy changed; reconnecting to PekoHub the new way");
                    return;
                }
                let seq = {
                    let mut s = network_state.write().await;
                    s.heartbeat_seq += 1;
                    s.heartbeat_seq
                };
                if network_tx.send(TunnelMessage::Heartbeat { seq }).is_err() {
                    return;
                }
                tokio::time::sleep(NETWORK_DOUBT).await;
                if network_state.read().await.last_ack_seq < seq {
                    info!("PekoHub did not answer after the network changed; reconnecting");
                    return;
                }
            }
        });

        // The tasks hold the socket's halves: when this connection ends,
        // or the client is cancelled (signing out drops this future), they
        // stop with it, and the socket closes. Left running they kept it
        // open, and PekoHub refused the next connection as `runtime already
        // connected` until it timed out.
        let _tasks = AbortOnDrop(vec![
            heartbeat_handle.abort_handle(),
            read_handle.abort_handle(),
            write_handle.abort_handle(),
            network_handle.abort_handle(),
        ]);

        // Wait for any task to finish (indicates disconnect)
        tokio::select! {
            _ = heartbeat_handle => {},
            _ = read_handle => {},
            _ = write_handle => {},
            _ = network_handle => {},
        }

        {
            let mut s = state.write().await;
            s.ready = false;
        }
        self.router.hub_state(false);

        info!("Tunnel connection closed");
        Ok(())
    }

    /// Handle an incoming tunnel message
    async fn handle_incoming_message(
        msg: TunnelMessage,
        state: &Arc<RwLock<TunnelState>>,
        request_handler: Option<&Handler>,
        handle: &TunnelHandle,
    ) {
        match msg {
            TunnelMessage::HeartbeatAck { seq } => {
                trace!("Received heartbeat ack seq={}", seq);
                let mut s = state.write().await;
                // A WebSocket ping is answered as seq 0; the newest ack
                // stays what a network change's check waits for.
                s.last_ack_seq = s.last_ack_seq.max(seq);
                s.missed_heartbeats = 0;
            }
            TunnelMessage::Heartbeat { seq } => {
                trace!("Received heartbeat ping seq={}", seq);
                // Echo back as ack
                let _ = handle.send(TunnelMessage::HeartbeatAck { seq });
            }
            TunnelMessage::Disconnect { reason } => {
                info!("Received disconnect: {}", reason);
            }
            // B5 cleanup: `TunnelMessage::InstanceDeregister` was deleted
            // from the enum — it was never sent on the wire, so the
            // inbound handler must never see it. If this `unreachable!`
            // fires, a sender re-introduced the variant without
            // updating the inbound match.
            TunnelMessage::ProxiedRequest { .. }
            | TunnelMessage::ProxiedResponse { .. }
            | TunnelMessage::StreamChunk { .. }
            | TunnelMessage::StreamEnd { .. }
            | TunnelMessage::StreamIteration { .. }
            | TunnelMessage::PrincipalRegistrationRejected { .. }
            | TunnelMessage::PrincipalRegistered { .. }
            | TunnelMessage::PrincipalUnlinked { .. }
            | TunnelMessage::PeerRuntimeOnline { .. }
            | TunnelMessage::GroupRegister { .. }
            | TunnelMessage::AccountGroupsRequest { .. }
            | TunnelMessage::GroupLookupRequest { .. }
            | TunnelMessage::GroupChainPublish { .. }
            | TunnelMessage::GroupChainRequest { .. }
            | TunnelMessage::PrincipalTransfer { .. }
            | TunnelMessage::PrincipalTransferRejected { .. }
            | TunnelMessage::PrincipalTransferOffered { .. }
            | TunnelMessage::PrincipalOwnerChanged { .. }
            | TunnelMessage::SavedSearchMatches { .. }
            | TunnelMessage::SavedSearchMatchesAck { .. }
            | TunnelMessage::CommunityWork { .. }
            | TunnelMessage::CommunityTyping { .. }
            | TunnelMessage::InstanceDeregister { .. }
            | TunnelMessage::InstanceList { .. }
            | TunnelMessage::InstanceAnnounce { .. }
            | TunnelMessage::AvatarPut { .. }
            | TunnelMessage::InstanceHeartbeat { .. }
            | TunnelMessage::ExposureUpdate { .. }
            | TunnelMessage::StatusUpdate { .. }
            // peko-channel cross-runtime PR-A: tunnel_channel_event
            // envelopes also flow through the request-handler seam.
            // Commit 2 lands the wire shape + signer/audit modules +
            // dispatcher context; commit 3 wires the inbound handler
            // (signature verify → append to local `events.jsonl`
            // mirror). Until then the dispatcher logs at `debug!`
            // and drops — safe default, no silent send loop.
            //
            // peko-channel cross-runtime PR-3a commit 1: add the
            // `tunnel_channel_invite` envelope alongside the event
            // variant. Commit 3 wires the inbound handler (signature
            // verify → bootstrap local mirror → emit synthetic
            // `ChannelEvent::Created`). Until then this falls through
            // to the same handler seam (which currently drops the
            // envelope at `debug!` because no dispatcher registers
            // the handler yet) — safe default, no silent bootstrap.
            | TunnelMessage::TunnelChannelEvent { .. }
            | TunnelMessage::TunnelChannelInvite { .. }
            | TunnelMessage::TunnelChannelHistoryRequest { .. }
            | TunnelMessage::TunnelChannelHistory { .. }
            | TunnelMessage::TunnelAttachmentRequest { .. }
            | TunnelMessage::TunnelAttachmentChunk { .. }
            | TunnelMessage::TunnelGroupInvitation { .. }
            | TunnelMessage::TunnelGroupJoin { .. }
            | TunnelMessage::TunnelAccountDmsRequest { .. }
            | TunnelMessage::TunnelAccountDms { .. }
            | TunnelMessage::TunnelPersonDmInvite { .. }
            | TunnelMessage::TunnelDmRoute { .. }
            | TunnelMessage::TunnelPekoModelsRequest { .. }
            | TunnelMessage::TunnelPekoModels { .. }
            | TunnelMessage::TunnelPekoUsageRequest { .. }
            | TunnelMessage::TunnelPekoUsage { .. }
            | TunnelMessage::TunnelAvatarGet { .. }
            | TunnelMessage::TunnelAvatar { .. }
            | TunnelMessage::AvatarPutRejected { .. }
            | TunnelMessage::TunnelPekoApprovalsRequest { .. }
            | TunnelMessage::TunnelPekoApprovals { .. }
            | TunnelMessage::TunnelPekoApprovalDecide { .. }
            | TunnelMessage::TunnelPekoApprovalDecided { .. }
            | TunnelMessage::TunnelPekoBrowserRequest { .. }
            | TunnelMessage::TunnelPekoBrowser { .. }
            | TunnelMessage::TunnelDirectAddresses { .. }
            | TunnelMessage::TunnelChannelActivity { .. }
            | TunnelMessage::TunnelGroupHeads { .. }
            | TunnelMessage::TunnelGroupPosts { .. }
            | TunnelMessage::TunnelGroupRoster { .. }
            | TunnelMessage::TunnelToolCall { .. }
            | TunnelMessage::TunnelToolResult { .. }
            | TunnelMessage::TunnelToolCancel { .. }
            | TunnelMessage::TunnelLendingOffer { .. }
            | TunnelMessage::TunnelLendingAsk { .. }
            | TunnelMessage::TunnelLendingWithdraw { .. }
            | TunnelMessage::TunnelLendingReceipt { .. }
            | TunnelMessage::TunnelDeviceRequest { .. }
            | TunnelMessage::TunnelDeviceResponse { .. }
            | TunnelMessage::TunnelDeviceEvent { .. }
            | TunnelMessage::TunnelDeviceGone { .. }
            | TunnelMessage::TunnelDeviceNotify { .. }
            | TunnelMessage::DeviceList { .. }
            | TunnelMessage::DeviceListAppended { .. }
            | TunnelMessage::DeviceStatus { .. }
            | TunnelMessage::DeviceRemovalKept { .. }
            | TunnelMessage::DeviceListResetAnswer { .. }
            | TunnelMessage::DeviceListReset { .. }
            | TunnelMessage::DeviceJoin { .. }
            | TunnelMessage::TunnelReadMark { .. }
            | TunnelMessage::GroupRegistered { .. }
            | TunnelMessage::GroupRegisterRejected { .. }
            | TunnelMessage::AccountGroups { .. }
            | TunnelMessage::GroupChainPublished { .. }
            | TunnelMessage::GroupChainRejected { .. }
            | TunnelMessage::GroupChain { .. }
            | TunnelMessage::GroupChainHead { .. }
            | TunnelMessage::GroupJoinAsk { .. }
            | TunnelMessage::GroupJoinAsked { .. }
            | TunnelMessage::GroupLookup { .. } => {
                if let Some(handler) = request_handler {
                    handler(msg, handle.clone()).await;
                } else {
                    debug!("No request handler registered, dropping message");
                }
            }
            TunnelMessage::RuntimeHello { .. }
            | TunnelMessage::TunnelChallenge { .. }
            | TunnelMessage::TunnelChallengeAck { .. }
            | TunnelMessage::RuntimeKeysRequest { .. }
            | TunnelMessage::RuntimeKeys { .. }
            | TunnelMessage::DeviceListRequest { .. }
            | TunnelMessage::DeviceListAppend { .. }
            | TunnelMessage::DeviceStatusRequest { .. }
            | TunnelMessage::DeviceRemovalKeep { .. }
            | TunnelMessage::DeviceListResetRequest { .. }
            | TunnelMessage::DeviceListResetStop { .. } => {
                warn!("Unexpected control message received after auth");
            }
            TunnelMessage::TunnelReady { .. } => {
                // Forward TunnelReady to the handler so dispatcher can announce instances
                if let Some(handler) = request_handler {
                    handler(msg, handle.clone()).await;
                } else {
                    debug!("No request handler registered, dropping TunnelReady");
                }
            }
        }
    }

    /// Build the RuntimeHello message with signed nonce
    fn build_runtime_hello(&self) -> Result<TunnelMessage, TunnelError> {
        let mut nonce_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let nonce = BASE64.encode(nonce_bytes);

        let signature = self.signing_key.sign(nonce.as_bytes());
        let signature_b64 = BASE64.encode(signature.to_bytes());

        Ok(TunnelMessage::RuntimeHello {
            runtime_id: self.credential.runtime_id.clone(),
            nonce,
            signature: signature_b64,
            key_statement: self.sealer.as_ref().map(|s| s.statement().to_string()),
        })
    }

    /// Sign a server-issued challenge nonce and return the base64
    /// signature. The nonce is signed as its UTF-8 byte string,
    /// matching how the server verifies it (text-mode
    /// `verifyDidKeySignature(did, nonce, signature)`).
    ///
    /// Only a nonce of the Hub's shape is signed ([`is_hub_challenge`]).
    /// The runtime key also signs every envelope as a compact JWS, whose
    /// signing input is `b64u(header).b64u(payload)`; a "challenge" of
    /// that shape would come back as a valid envelope signature, letting
    /// a Hub forge anything this runtime signs.
    fn sign_challenge(&self, nonce: &str) -> Result<String, TunnelError> {
        if !is_hub_challenge(nonce) {
            return Err(TunnelError::AuthFailed(
                "PekoHub sent a challenge that is not a 32-byte base64url nonce; refusing to sign it"
                    .to_string(),
            ));
        }
        let signature = self.signing_key.sign(nonce.as_bytes());
        Ok(BASE64.encode(signature.to_bytes()))
    }

    /// Check if the tunnel is currently connected and authenticated
    pub async fn is_ready(&self) -> bool {
        self.state.read().await.ready
    }

    /// Build a rustls connector from the optional `[tls]` config.
    ///
    /// When no TLS config is present, the config trusts the WebPKI
    /// roots. When present, loads custom CA, client cert/key for mTLS,
    /// and optionally installs a certificate pin verifier.
    ///
    /// A connector is always returned, so the tunnel's TLS config never
    /// comes from tokio-tungstenite's built-in default (which needs a
    /// process-level rustls crypto provider and panics without one).
    /// A plain `ws://` hub ignores the connector.
    fn build_tls_connector(tls: Option<&TunnelTlsConfig>) -> Result<Connector, TunnelError> {
        let config = crate::tunnel::tls::build_client_config(
            tls.and_then(|t| t.ca_path.as_deref()),
            tls.and_then(|t| t.cert_path.as_deref()),
            tls.and_then(|t| t.key_path.as_deref()),
            tls.and_then(|t| t.pinned_cert_sha256.as_deref()),
        )
        .map_err(|e| TunnelError::AuthFailed(e.to_string()))?;

        Ok(Connector::Rustls(config))
    }
}

/// Decode a single WebSocket message into a `TunnelMessage`.
///
/// The tunnel carries messages as either `Binary` (JSON bytes) or
/// `Text` frames; both are accepted for forward-compatibility.
fn decode_tunnel_message(msg: Message) -> Result<TunnelMessage, TunnelError> {
    match msg {
        Message::Binary(bytes) => TunnelMessage::from_bytes(&bytes)
            .map_err(|e| TunnelError::InvalidMessage(e.to_string())),
        Message::Text(text) => TunnelMessage::from_bytes(text.as_bytes())
            .map_err(|e| TunnelError::InvalidMessage(e.to_string())),
        Message::Close(frame) => Err(TunnelError::AuthFailed(format!(
            "Connection closed during auth: {:?}",
            frame
        ))),
        other => Err(TunnelError::AuthFailed(format!(
            "Unexpected message type during auth: {:?}",
            other
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> Arc<SigningKey> {
        Arc::new(SigningKey::from_bytes(&[7u8; 32]))
    }

    #[tokio::test]
    async fn test_tunnel_handle_send() {
        let (tx, mut rx) = mpsc::channel(TUNNEL_OUTBOUND_BUFFER_SIZE);
        let handle = TunnelHandle { tx };

        handle.send(TunnelMessage::Heartbeat { seq: 1 }).unwrap();

        match rx.recv().await {
            Some(TunnelMessage::Heartbeat { seq }) => assert_eq!(seq, 1),
            _ => panic!("Expected heartbeat message"),
        }
    }

    #[tokio::test]
    async fn test_tunnel_handle_send_fails_when_buffer_full() {
        let (tx, _rx) = mpsc::channel(1);
        let handle = TunnelHandle { tx };

        handle.send(TunnelMessage::Heartbeat { seq: 1 }).unwrap();
        assert!(handle.send(TunnelMessage::Heartbeat { seq: 2 }).is_err());
    }

    #[tokio::test]
    async fn test_tunnel_client_creation() {
        let cred = PekoHubCredential {
            url: "wss://example.com/v1/tunnel".to_string(),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let client = TunnelClient::new(cred, test_key());
        assert!(!client.is_ready().await);
        assert_eq!(
            client.max_reconnect_attempts(),
            DEFAULT_MAX_RECONNECT_ATTEMPTS
        );
    }

    #[tokio::test]
    async fn test_heartbeat_timeout_exits_loop() {
        let cred = PekoHubCredential {
            url: "wss://example.com/v1/tunnel".to_string(),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let client = TunnelClient::new(cred, test_key());

        // Simulate the server's advertised heartbeat interval.
        {
            let mut s = client.state.write().await;
            s.heartbeat_interval_secs = 1;
        }

        let tx = client.router.handle();
        let state = client.state.clone();
        let max_missed = client.max_missed_heartbeats;
        let heartbeat_interval = 1;

        let heartbeat_handle = tokio::spawn(async move {
            let mut tick = interval(Duration::from_secs(heartbeat_interval as u64));
            loop {
                tick.tick().await;
                let seq = {
                    let mut s = state.write().await;
                    if s.missed_heartbeats >= max_missed {
                        break;
                    }
                    s.heartbeat_seq += 1;
                    s.missed_heartbeats += 1;
                    s.heartbeat_seq
                };
                if tx.send(TunnelMessage::Heartbeat { seq }).is_err() {
                    break;
                }
            }
        });

        let timeout = tokio::time::timeout(Duration::from_secs(10), heartbeat_handle).await;
        assert!(timeout.is_ok(), "heartbeat loop did not exit on timeout");

        let s = client.state.read().await;
        assert!(s.missed_heartbeats >= DEFAULT_MAX_MISSED_HEARTBEATS);
    }

    #[tokio::test]
    async fn test_heartbeat_ack_resets_missed_count() {
        let cred = PekoHubCredential {
            url: "wss://example.com/v1/tunnel".to_string(),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let client = TunnelClient::new(cred, test_key());

        {
            let mut s = client.state.write().await;
            s.missed_heartbeats = 2;
        }

        let handle = client.router.handle();
        TunnelClient::handle_incoming_message(
            TunnelMessage::HeartbeatAck { seq: 5 },
            &client.state,
            None,
            &handle,
        )
        .await;

        let s = client.state.read().await;
        assert_eq!(s.missed_heartbeats, 0);
        assert_eq!(s.last_ack_seq, 5);
    }

    /// Issue #8: when the tunnel cannot reach PekoHub, `run()` says
    /// `Degraded` once after `max_reconnect_attempts` failures, and then
    /// keeps trying slowly: it does not return.
    #[tokio::test]
    async fn test_run_caps_reconnect_attempts_and_emits_degraded() {
        // Point at a closed port so every connect attempt fails fast.
        let cred = PekoHubCredential {
            url: "ws://127.0.0.1:1/v1/tunnel".to_string(),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let mut client = TunnelClient::new_with(cred, test_key(), 2);

        let captured: std::sync::Arc<tokio::sync::Mutex<Vec<TunnelStatusUpdate>>> =
            std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let captured_for_cb = captured.clone();
        client.on_status(move |update| {
            let captured = captured_for_cb.clone();
            async move {
                captured.lock().await.push(update);
            }
        });

        let running = tokio::spawn(client.run());
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let degraded = captured
                .lock()
                .await
                .iter()
                .any(|u| matches!(u, TunnelStatusUpdate::Degraded { .. }));
            if degraded {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no Degraded within 10s — cap not signalled"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // It waits for its next try; it has not given up.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!running.is_finished(), "run() returned after the cap");
        running.abort();

        let updates = captured.lock().await.clone();
        // First failure: Disconnected{attempts:1}. Second failure hits the
        // cap and emits Degraded{attempts:2}.
        assert!(
            updates
                .iter()
                .any(|u| matches!(u, TunnelStatusUpdate::Degraded { attempts: 2, .. })),
            "expected Degraded{{attempts:2,..}} in {:?}",
            updates
        );
        assert!(
            updates
                .iter()
                .any(|u| matches!(u, TunnelStatusUpdate::Disconnected { attempts: 1, .. })),
            "expected at least one Disconnected{{attempts:1,..}} in {:?}",
            updates
        );
    }

    /// A PekoHub that takes the connection and never answers: the attempt
    /// ends, and the loop tries again, instead of waiting on it for good
    /// (found 2026-12-13: a computer kept such a socket for half an hour
    /// and nothing it sent left).
    #[tokio::test]
    async fn a_connection_that_never_answers_is_given_up() {
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = silent.local_addr().unwrap().port();
        let held = tokio::spawn(async move {
            let mut sockets = Vec::new();
            loop {
                let (socket, _) = silent.accept().await.unwrap();
                sockets.push(socket);
            }
        });
        let cred = PekoHubCredential {
            url: format!("ws://127.0.0.1:{port}/v1/tunnel"),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let mut client = TunnelClient::new(cred, test_key());
        client.handshake_timeout = Duration::from_millis(200);

        let attempt = timeout(Duration::from_secs(5), client.connect_and_serve())
            .await
            .expect("the attempt waited on a silent PekoHub");
        held.abort();
        assert!(
            matches!(
                attempt,
                Err(TunnelError::Timeout(_, "opening the connection"))
            ),
            "{attempt:?}"
        );
        assert!(!client.router.hub_up());
    }

    /// A PekoHub that lets the runtime in and then keeps the connection
    /// open, answering nothing more.
    async fn hub_that_lets_in(heartbeat_interval_secs: u32) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hub = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let _hello = ws.next().await.unwrap().unwrap();
            let challenge = TunnelMessage::TunnelChallenge {
                nonce: "A".repeat(CHALLENGE_NONCE_CHARS),
            };
            ws.send(Message::Binary(challenge.to_bytes().unwrap().into()))
                .await
                .unwrap();
            let _ack = ws.next().await.unwrap().unwrap();
            let ready = TunnelMessage::TunnelReady {
                heartbeat_interval_secs,
                community_typing: None,
            };
            ws.send(Message::Binary(ready.to_bytes().unwrap().into()))
                .await
                .unwrap();
            while let Some(Ok(_)) = ws.next().await {}
        });
        (port, hub)
    }

    /// A status listener hears `Connected` once PekoHub lets the runtime in,
    /// while the connection is still open, not only after it ends.
    #[tokio::test]
    async fn connected_is_said_when_the_connection_is_ready() {
        let (port, hub) = hub_that_lets_in(30).await;
        let cred = PekoHubCredential {
            url: format!("ws://127.0.0.1:{port}/v1/tunnel"),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let mut client = TunnelClient::new(cred, test_key());
        let heard: std::sync::Arc<tokio::sync::Mutex<Vec<TunnelStatusUpdate>>> =
            std::sync::Arc::default();
        let for_cb = heard.clone();
        client.on_status(move |update| {
            let heard = for_cb.clone();
            async move { heard.lock().await.push(update) }
        });
        let served = timeout(Duration::from_secs(1), client.connect_and_serve()).await;
        hub.abort();
        assert!(served.is_err(), "the connection closed: {served:?}");
        let heard = heard.lock().await;
        assert!(
            matches!(heard.as_slice(), [TunnelStatusUpdate::Connected]),
            "{heard:?}"
        );
    }

    /// After a heartbeat timeout the next connection starts afresh: it
    /// stays up instead of closing the moment it is ready (found
    /// 2026-12-14: the missed count outlived the connection, so every
    /// reconnect after one timeout was closed at once by its own
    /// heartbeat).
    #[tokio::test]
    async fn a_new_connection_does_not_inherit_missed_heartbeats() {
        let (port, hub) = hub_that_lets_in(30).await;
        let cred = PekoHubCredential {
            url: format!("ws://127.0.0.1:{port}/v1/tunnel"),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let mut client = TunnelClient::new(cred, test_key());
        // The previous connection ended in a heartbeat timeout.
        client.state.write().await.missed_heartbeats = DEFAULT_MAX_MISSED_HEARTBEATS;

        let served = timeout(Duration::from_secs(1), client.connect_and_serve()).await;
        hub.abort();
        assert!(
            served.is_err(),
            "the new connection closed at once: {served:?}"
        );
        let s = client.state.read().await;
        assert_eq!(
            s.missed_heartbeats, 1,
            "one heartbeat sent, none missed before it"
        );
    }

    /// A proxy that answers one `CONNECT` and then joins the two sides,
    /// recording the request line it was sent.
    async fn http_proxy() -> (u16, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let proxy = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                client.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            let target = head.split_whitespace().nth(1).unwrap().to_string();
            let mut upstream = tokio::net::TcpStream::connect(&target).await.unwrap();
            client
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
            let line = head.lines().next().unwrap().to_string();
            tokio::spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
            line
        });
        (port, proxy)
    }

    /// With a proxy set, the tunnel opens through it and is let in
    /// (found 2026-12-14: the tunnel ignored the proxy runtime HTTP used,
    /// and its direct way to PekoHub barely worked).
    #[tokio::test]
    async fn the_tunnel_goes_through_the_http_proxy() {
        let (hub_port, hub) = hub_that_lets_in(30).await;
        let (proxy_port, proxy) = http_proxy().await;
        let cred = PekoHubCredential {
            url: format!("ws://127.0.0.1:{hub_port}/v1/tunnel"),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let mut client = TunnelClient::new(cred, test_key());
        client.proxy_rules = Arc::new(ProxyRules::Fixed(
            hyper_util::client::proxy::matcher::Matcher::builder()
                .http(format!("http://127.0.0.1:{proxy_port}"))
                .build(),
        ));

        let served = timeout(Duration::from_secs(1), client.connect_and_serve()).await;
        hub.abort();
        assert!(served.is_err(), "the tunnel did not stay up: {served:?}");
        assert!(client.state.read().await.ready, "the hub never let it in");
        assert_eq!(
            proxy.await.unwrap(),
            format!("CONNECT 127.0.0.1:{hub_port} HTTP/1.1")
        );
    }

    fn challenge_client() -> TunnelClient {
        let cred = PekoHubCredential {
            url: "wss://example.com/v1/tunnel".to_string(),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        TunnelClient::new(cred, test_key())
    }

    #[test]
    fn signs_a_hub_shaped_challenge() {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let nonce = URL_SAFE_NO_PAD.encode([9u8; 32]);
        assert_eq!(nonce.len(), CHALLENGE_NONCE_CHARS);
        let signature = challenge_client().sign_challenge(&nonce).unwrap();
        let bytes = BASE64.decode(signature).unwrap();
        let signature = ed25519_dalek::Signature::from_slice(&bytes).unwrap();
        test_key()
            .verifying_key()
            .verify_strict(nonce.as_bytes(), &signature)
            .unwrap();
    }

    /// A Hub must not get an envelope signature by sending a JWS signing
    /// input as its challenge (the runtime key signs both).
    #[test]
    fn refuses_a_challenge_shaped_like_a_jws_signing_input() {
        use super::super::tunnel_channel_signature::{jws_sign, jws_verify};
        let forged = br#"{"v":"peko-channel-event/2","request_id":"forged"}"#;
        let jws = jws_sign(&test_key(), forged);
        let signing_input = jws.rsplit_once('.').unwrap().0;

        // What a raw signature of that input would have been: a valid JWS.
        let raw = test_key().sign(signing_input.as_bytes());
        let compact = format!(
            "{signing_input}.{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.to_bytes())
        );
        assert!(jws_verify(&test_key().verifying_key(), &compact).is_ok());

        let refused = challenge_client().sign_challenge(signing_input);
        assert!(matches!(refused, Err(TunnelError::AuthFailed(_))));
    }

    #[test]
    fn refuses_challenges_of_another_length_or_alphabet() {
        let client = challenge_client();
        for nonce in [
            String::new(),
            "server-nonce".to_string(),
            "A".repeat(CHALLENGE_NONCE_CHARS - 1),
            "A".repeat(CHALLENGE_NONCE_CHARS + 1),
            format!("{}=", "A".repeat(CHALLENGE_NONCE_CHARS - 1)),
            format!("{}.", "A".repeat(CHALLENGE_NONCE_CHARS - 1)),
            format!("{}+", "A".repeat(CHALLENGE_NONCE_CHARS - 1)),
        ] {
            assert!(client.sign_challenge(&nonce).is_err(), "signed {nonce:?}");
        }
    }

    /// Issue #8: `new_with` honors a small cap so an integration test
    /// can verify degraded surfacing end-to-end without 28-minute waits.
    #[tokio::test]
    async fn test_new_with_custom_cap() {
        let cred = PekoHubCredential {
            url: "wss://example.com/v1/tunnel".to_string(),
            runtime_id: "did:key:z6MkTest".to_string(),
            tls: None,
        };
        let client = TunnelClient::new_with(cred, test_key(), 7);
        assert_eq!(client.max_reconnect_attempts(), 7);
    }

    #[test]
    fn test_build_tls_connector_none_uses_webpki_roots() {
        // No `[tls]` section still yields our own rustls config (WebPKI
        // roots, explicit crypto provider) rather than the library default.
        let connector = TunnelClient::build_tls_connector(None).unwrap();
        assert!(matches!(connector, Connector::Rustls(_)));
    }

    #[test]
    fn test_build_tls_connector_rejects_missing_ca_file() {
        let tls = TunnelTlsConfig {
            ca_path: Some(std::path::PathBuf::from("/nonexistent/ca.pem")),
            cert_path: None,
            key_path: None,
            pinned_cert_sha256: None,
        };
        let result = TunnelClient::build_tls_connector(Some(&tls));
        match result {
            Err(e) => assert!(e.to_string().contains("Failed to read TLS file")),
            Ok(_) => panic!("expected error for missing CA file"),
        }
    }

    #[test]
    fn test_build_tls_connector_builds_with_pin_only() {
        let tls = TunnelTlsConfig {
            ca_path: None,
            cert_path: None,
            key_path: None,
            pinned_cert_sha256: Some(BASE64.encode([0u8; 32])),
        };
        let connector = TunnelClient::build_tls_connector(Some(&tls)).unwrap();
        assert!(matches!(connector, Connector::Rustls(_)));
    }
}
