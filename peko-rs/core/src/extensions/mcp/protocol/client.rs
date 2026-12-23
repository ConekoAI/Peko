//! MCP client implementation
//!
//! Provides a high-level client for communicating with MCP servers.
//! Handles JSON-RPC request/response correlation, initialization, and lifecycle.

use crate::extensions::mcp::protocol::transport::{McpTransport, TransportError};
use crate::extensions::mcp::protocol::types::{
    ClientCapabilities, Implementation, InitializeRequest, InitializeResult, JsonRpcError,
    JsonRpcErrorResponse, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    RequestId, ServerInfo, JSONRPC_VERSION, MCP_PROTOCOL_VERSION,
};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, trace, warn};

/// Errors that can occur during MCP client operations
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("Transport error: {0}")]
    Transport(#[from] TransportError),

    #[error("JSON-RPC error: {0} ({1})")]
    JsonRpc(i32, String),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("Already initialized")]
    AlreadyInitialized,

    #[error("Request timeout")]
    Timeout,

    #[error("Request cancelled: {0}")]
    Cancelled(String),

    #[error("Invalid response: {0}")]
    InvalidResponse(String),
}

/// Result type for client operations
pub type Result<T> = std::result::Result<T, ClientError>;

/// Handler for server-initiated JSON-RPC requests.
///
/// MCP servers can send requests to the client (e.g. `sampling/createMessage`).
/// `McpClient` answers every such request with "method not found"; the SDK
/// connection hands sampling requests to an implementation of this.
#[async_trait]
pub trait ServerRequestHandler: Send + Sync {
    /// Handle a server-initiated request.
    async fn handle_request(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> std::result::Result<serde_json::Value, JsonRpcError>;
}

/// MCP client for communicating with MCP servers
///
/// Manages the connection lifecycle and provides high-level methods
/// for MCP protocol operations.
pub struct McpClient {
    /// The underlying transport (shared with the background receive loop)
    transport: Arc<dyn McpTransport>,
    /// Server information after initialization
    server_info: Option<ServerInfo>,
    /// Request counter for generating unique IDs
    request_counter: AtomicU64,
    /// Client capabilities
    client_capabilities: ClientCapabilities,
    /// Client implementation info
    client_info: Implementation,
    /// Pending requests waiting for a JSON-RPC response
    pending: Arc<Mutex<HashMap<RequestId, tokio::sync::oneshot::Sender<JsonRpcResponse>>>>,
    /// Receive task handle
    receive_task: Option<tokio::task::JoinHandle<()>>,
    /// Shutdown signal for the receive loop
    shutdown_tx: Option<mpsc::Sender<()>>,
}

/// Dropping an invocation removes correlation state and cancels only that request.
struct PendingRequestGuard {
    id: RequestId,
    pending: Arc<Mutex<HashMap<RequestId, tokio::sync::oneshot::Sender<JsonRpcResponse>>>>,
    transport: Arc<dyn McpTransport>,
}
impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        let id = self.id.clone();
        let pending = self.pending.clone();
        let transport = self.transport.clone();
        tokio::spawn(async move {
            if pending.lock().await.remove(&id).is_some() {
                let _ = transport
                    .send(JsonRpcMessage::Notification(JsonRpcNotification::new(
                        "notifications/cancelled",
                        Some(serde_json::json!({"requestId":id,"reason":"Peko invocation ended"})),
                    )))
                    .await;
            }
        });
    }
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpClient")
            .field("server_info", &self.server_info)
            .field("request_counter", &self.request_counter)
            .field("client_capabilities", &self.client_capabilities)
            .field("client_info", &self.client_info)
            .field("initialized", &self.server_info.is_some())
            .finish_non_exhaustive()
    }
}

impl McpClient {
    /// Create a new MCP client with custom capabilities
    ///
    /// # Arguments
    /// * `transport` - The transport to use
    /// * `capabilities` - Client capabilities to advertise
    /// * `client_info` - Client implementation information
    #[must_use]
    pub fn with_capabilities(
        transport: Box<dyn McpTransport>,
        capabilities: ClientCapabilities,
        client_info: Implementation,
    ) -> Self {
        let transport = Arc::from(transport);
        let pending: Arc<Mutex<HashMap<RequestId, tokio::sync::oneshot::Sender<JsonRpcResponse>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>(1);

        let receive_task =
            Self::spawn_receive_loop(Arc::clone(&transport), Arc::clone(&pending), shutdown_rx);

        Self {
            transport,
            server_info: None,
            request_counter: AtomicU64::new(1),
            client_capabilities: capabilities,
            client_info,
            pending,
            receive_task: Some(receive_task),
            shutdown_tx: Some(shutdown_tx),
        }
    }

    /// Spawn the background receive/dispatch loop.
    fn spawn_receive_loop(
        transport: Arc<dyn McpTransport>,
        pending: Arc<Mutex<HashMap<RequestId, tokio::sync::oneshot::Sender<JsonRpcResponse>>>>,
        mut shutdown_rx: mpsc::Receiver<()>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let recv_timeout = Duration::from_millis(500);
            loop {
                let msg = tokio::select! {
                    _ = shutdown_rx.recv() => {
                        trace!("MCP receive loop shutting down");
                        break;
                    }
                    msg = transport.recv(recv_timeout) => msg,
                };

                match msg {
                    Ok(Some(JsonRpcMessage::Response(response))) => {
                        let id = response.id().clone();
                        let sender = pending.lock().await.remove(&id);
                        if let Some(tx) = sender {
                            trace!("Routing response for request {}", id);
                            let _ = tx.send(response);
                        } else {
                            warn!("Received response for unknown request id: {}", id);
                        }
                    }
                    Ok(Some(JsonRpcMessage::Request(request))) => {
                        trace!(
                            "Received server-initiated request {}: {}",
                            request.id,
                            request.method
                        );
                        let response = JsonRpcMessage::Response(JsonRpcResponse::Error(
                            JsonRpcErrorResponse {
                                jsonrpc: JSONRPC_VERSION.to_string(),
                                id: request.id,
                                error: JsonRpcError {
                                    code: JsonRpcError::METHOD_NOT_FOUND,
                                    message: format!("Method '{}' not found", request.method),
                                    data: None,
                                },
                            },
                        ));
                        if let Err(e) = transport.send(response).await {
                            warn!("Failed to send method-not-found response: {}", e);
                        }
                    }
                    Ok(Some(JsonRpcMessage::Notification(notification))) => {
                        trace!("Received notification: {}", notification.method);
                    }
                    Ok(None) => {
                        // Receive timeout — loop and check shutdown signal
                    }
                    Err(e) => {
                        warn!("MCP transport receive error: {}", e);
                        // If the transport has become permanently unhealthy, exit the loop
                        // so we don't burn CPU waiting for a dead connection.
                        if !transport.is_healthy() {
                            warn!("MCP transport unhealthy; exiting receive loop");
                            break;
                        }
                        // Otherwise continue; the transport may recover or the client
                        // will be shut down explicitly via `shutdown_tx`.
                    }
                }
            }
            // No answer can arrive any more: every waiting call ends now.
            pending.lock().await.clear();
        })
    }

    /// Initialize the connection to the MCP server
    ///
    /// This must be called before any other operations.
    /// Performs the MCP initialization handshake.
    ///
    /// # Returns
    /// The server information returned by the server
    ///
    /// # Errors
    /// * `ClientError::AlreadyInitialized` if already initialized
    /// * `ClientError::Transport` if communication fails
    pub async fn initialize(&mut self) -> Result<&ServerInfo> {
        if self.server_info.is_some() {
            return Err(ClientError::AlreadyInitialized);
        }

        debug!("Initializing MCP client");

        // Send initialize request
        let request = InitializeRequest {
            protocol_version: MCP_PROTOCOL_VERSION.to_string(),
            capabilities: self.client_capabilities.clone(),
            client_info: self.client_info.clone(),
        };

        let result: InitializeResult = self
            .request("initialize", Some(serde_json::to_value(request)?))
            .await?;

        // Validate protocol version
        if result.protocol_version != MCP_PROTOCOL_VERSION {
            warn!(
                "Server protocol version ({}) doesn't match client ({})",
                result.protocol_version, MCP_PROTOCOL_VERSION
            );
        }

        // Store server info
        self.server_info = Some(ServerInfo::from(result));

        // Send initialized notification
        self.notify("notifications/initialized", None).await?;

        debug!("MCP client initialized successfully");
        Ok(self.server_info.as_ref().unwrap())
    }

    /// Whether the server can still answer.
    pub fn is_healthy(&self) -> bool {
        self.transport.is_healthy()
    }

    /// Get server information
    ///
    /// # Returns
    /// * `Some(&ServerInfo)` if initialized
    /// * `None` if not initialized
    pub fn server_info(&self) -> Option<&ServerInfo> {
        self.server_info.as_ref()
    }

    // ==========================================================================
    // Low-level Operations
    // ==========================================================================

    /// Send a request and wait for response
    ///
    /// # Arguments
    /// * `method` - JSON-RPC method name
    /// * `params` - Request parameters (optional)
    ///
    /// # Returns
    /// Deserialized response
    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<T> {
        let value = self
            .request_json(
                method,
                params.unwrap_or_default(),
                Some(Duration::from_secs(30)),
            )
            .await?;
        serde_json::from_value(value)
            .map_err(|_| ClientError::InvalidResponse(format!("Invalid response for {method}")))
    }

    /// Compatibility transport operation with an explicit, optional deadline.
    pub(crate) async fn request_json(
        &self,
        method: &str,
        params: serde_json::Value,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value> {
        let id = self.next_request_id();
        let (tx, rx) = tokio::sync::oneshot::channel();

        // Register pending request before sending so the receive loop can route the response.
        self.pending.lock().await.insert(id.clone(), tx);
        let _pending = PendingRequestGuard {
            id: id.clone(),
            pending: self.pending.clone(),
            transport: self.transport.clone(),
        };

        let request =
            JsonRpcMessage::Request(JsonRpcRequest::new(id.clone(), method, Some(params)));
        trace!("Sending request {}: {}", id, method);

        if let Err(e) = self.transport.send(request).await {
            self.pending.lock().await.remove(&id);
            return Err(ClientError::Transport(e));
        }

        let response = async {
            match timeout {
                Some(timeout) => tokio::time::timeout(timeout, rx).await,
                None => Ok(rx.await),
            }
        };
        match response.await {
            Ok(Ok(response)) => match response.into_result() {
                Ok(result) => Ok(result),
                Err(error) => Err(ClientError::JsonRpc(error.code, error.message)),
            },
            Ok(Err(_)) => {
                self.pending.lock().await.remove(&id);
                Err(ClientError::Cancelled(format!(
                    "Response channel closed for request {id}"
                )))
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(ClientError::Timeout)
            }
        }
    }

    /// Send a notification (no response expected)
    async fn notify(&self, method: &str, params: Option<serde_json::Value>) -> Result<()> {
        let notification = JsonRpcMessage::Notification(JsonRpcNotification::new(method, params));
        self.transport.send(notification).await?;
        Ok(())
    }

    /// Generate next request ID
    fn next_request_id(&self) -> RequestId {
        let id = self.request_counter.fetch_add(1, Ordering::SeqCst);
        RequestId::Number(id as i64)
    }

    /// Shutdown the client gracefully
    pub async fn shutdown(&mut self) -> Result<()> {
        debug!("Shutting down MCP client");

        // If initialized, try to send a graceful shutdown notification
        // This is a non-standard but helpful notification to let the server know
        // the client is disconnecting (some servers handle this better than EOF)
        if self.server_info.is_some() {
            debug!("Sending shutdown notification to server");
            // Use a short timeout since we don't care if it fails
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                self.notify("notifications/exit", None),
            )
            .await;
        }

        // Signal receive loop to stop
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(()).await;
        }

        // Wait for receive task to complete
        if let Some(task) = self.receive_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }

        // Close transport
        self.transport.close().await?;

        debug!("MCP client shut down");
        Ok(())
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        // Abort the receive task so retired client generations release transports.
        if let Some(task) = self.receive_task.take() {
            task.abort();
        }
        if self.server_info.is_some() {
            debug!("McpClient dropped without explicit shutdown");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::mcp::protocol::transport::InMemoryTransport;

    fn client_over(transport: InMemoryTransport) -> McpClient {
        McpClient::with_capabilities(
            Box::new(transport),
            ClientCapabilities::default(),
            Implementation {
                name: "peko".to_string(),
                version: "0.0.0".to_string(),
            },
        )
    }

    fn create_test_client() -> (McpClient, McpClient) {
        let (transport1, transport2) = InMemoryTransport::pair();

        // Client 1 will be our MCP client
        let client1 = client_over(transport1);

        // Client 2 will simulate the server (not a real server, just for testing transport)
        let _client2 = client_over(transport2);

        (client1, _client2)
    }

    #[tokio::test]
    async fn test_request_id_generation() {
        let (client, _) = create_test_client();

        let id1 = client.next_request_id();
        let id2 = client.next_request_id();
        let id3 = client.next_request_id();

        // IDs should be sequential
        assert_eq!(id1, RequestId::Number(1));
        assert_eq!(id2, RequestId::Number(2));
        assert_eq!(id3, RequestId::Number(3));
    }

    // Note: Full integration tests with a mock server would go here
    // but require more setup to simulate the server's responses
}
