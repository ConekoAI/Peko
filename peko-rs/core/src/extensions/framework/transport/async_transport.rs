//! Async Task Transport Abstraction (ADR-020 Phase 3)
//!
//! Provides a trait-based abstraction over async task execution so that the
//! `AsyncExecutionRouter` can work identically whether it is running inside the
//! daemon (local execution) or inside a test harness.
//!
//! 2026-09-27 consolidation (ADR-063 (dead IPC path)): the IPC transports
//! are deleted. ADR-021 made the daemon the central runtime — the CLI is a
//! pure IPC client that never executes tools, so `DaemonIpcTransport` (and
//! its `DaemonTransport` projection, the `UnavailableAsyncTransport`
//! fail-fast mode, and `ipc::create_transport`) had no live producer. What
//! remains is the single in-process [`LocalAsyncTransport`]; the trait stays
//! because the router stores `Arc<dyn AsyncTaskTransport>` and tests
//! substitute mocks.

use crate::async_exec::executor::{
    AsyncTaskId, AsyncTaskReceipt, AsyncTaskStatus, AsyncToolConfig,
};
use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;

/// Boxed async execution closure type
///
/// Returns `Value` directly — tool-specific formatting is handled at delivery time.
pub type BoxedExecutionFn = Box<
    dyn FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>
        + Send,
>;

/// Transport abstraction for async task execution
///
/// The single production implementation is [`LocalAsyncTransport`], which
/// runs tasks in-process via `AsyncExecutor` (daemon mode).
#[async_trait::async_trait]
pub trait AsyncTaskTransport: Send + Sync {
    /// Spawn a task from the execution closure `AsyncExecutionRouter`
    /// has already built. Cancelling the task sends `true` on
    /// `cancel_signal`.
    #[allow(clippy::too_many_arguments)]
    async fn spawn_task_boxed(
        &self,
        task_id: AsyncTaskId,
        tool_name: String,
        params: Value,
        session_key: String,
        workspace: std::path::PathBuf,
        config: AsyncToolConfig,
        cancel_signal: Option<tokio::sync::watch::Sender<bool>>,
        execution_fn: BoxedExecutionFn,
    ) -> Result<AsyncTaskReceipt>;

    /// Get the current status of a task
    async fn get_status(&self, task_id: &AsyncTaskId) -> Result<Option<AsyncTaskStatus>>;

    /// Cancel a running or pending task
    ///
    /// Returns `true` if the task was found and cancelled.
    async fn cancel_task(&self, task_id: &AsyncTaskId) -> Result<bool>;

    /// Flip the task's `deliver_completion` flag on so its terminal
    /// outcome is pushed to the session inbox. The router calls this
    /// when a call detaches past its timeout and the agent receives a
    /// `queued` receipt. Default: `Ok(false)` (unsupported).
    async fn deliver_on_completion(&self, _task_id: &AsyncTaskId) -> Result<bool> {
        Ok(false)
    }

    /// Drop finished tasks past their retention window; returns how many.
    async fn purge_finished(&self) -> usize {
        0
    }
}

// ================================================================================
// LocalAsyncTransport — used inside the daemon
// ================================================================================

use crate::async_exec::executor::AsyncExecutor;

/// Local transport that executes tasks in-process via `AsyncExecutor`
#[derive(Debug, Clone)]
pub struct LocalAsyncTransport {
    executor: Arc<AsyncExecutor>,
}

impl LocalAsyncTransport {
    /// Create a new local transport wrapping the given executor
    pub fn new(executor: Arc<AsyncExecutor>) -> Self {
        Self { executor }
    }

    /// Create from a bare `AsyncExecutor`
    pub fn from_executor(executor: AsyncExecutor) -> Self {
        Self::new(Arc::new(executor))
    }
}

#[async_trait::async_trait]
impl AsyncTaskTransport for LocalAsyncTransport {
    async fn spawn_task_boxed(
        &self,
        task_id: AsyncTaskId,
        tool_name: String,
        params: Value,
        session_key: String,
        _workspace: std::path::PathBuf,
        config: AsyncToolConfig,
        cancel_signal: Option<tokio::sync::watch::Sender<bool>>,
        execution_fn: BoxedExecutionFn,
    ) -> Result<AsyncTaskReceipt> {
        self.executor
            .execute_boxed(
                task_id,
                tool_name,
                params,
                session_key,
                config,
                cancel_signal,
                execution_fn,
            )
            .await
    }

    async fn get_status(&self, task_id: &AsyncTaskId) -> Result<Option<AsyncTaskStatus>> {
        Ok(self.executor.check_status(task_id).await)
    }

    async fn cancel_task(&self, task_id: &AsyncTaskId) -> Result<bool> {
        self.executor.cancel(task_id).await
    }

    async fn deliver_on_completion(&self, task_id: &AsyncTaskId) -> Result<bool> {
        Ok(self.executor.enable_completion_delivery(task_id).await)
    }

    async fn purge_finished(&self) -> usize {
        self.executor.registry().write().await.cleanup_completed()
    }
}

impl LocalAsyncTransport {
    /// Get a reference to the underlying executor
    pub fn executor(&self) -> &AsyncExecutor {
        &self.executor
    }
}

// ================================================================================
// Transport factory
// ================================================================================

/// Create a local transport whose executor pushes completions into
/// `inbox_registry`. The daemon passes the registry it shares with the
/// agentic loop.
pub fn create_local_transport_with_inbox(
    inbox_registry: Arc<peko_session::InboxRegistry>,
) -> Arc<dyn AsyncTaskTransport> {
    // Calls from a bound principal route through that principal's
    // executor; this transport only carries calls without one (system
    // work, visible to no principal).
    let executor = crate::async_exec::executor::AsyncExecutor::new(inbox_registry);
    Arc::new(LocalAsyncTransport::from_executor(executor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_local_transport_new() {
        let executor = AsyncExecutor::new(crate::async_exec::executor::standalone_inbox_registry());
        let transport = LocalAsyncTransport::from_executor(executor);
        let _ = transport.executor();
    }
}
