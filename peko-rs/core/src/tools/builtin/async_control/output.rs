//! Async action output tool — read the result of a background task.
//!
//! Optionally blocks until the task reaches a terminal state via
//! `AsyncRuntime::wait_for_completion`. The per-runtime adapter in
//! the framework host threads the actual `AsyncExecutor` through
//! `wait_for_completion` so blocking reads work uniformly.

use async_trait::async_trait;
use serde_json::json;
use std::time::Duration;

use peko_tools_core::{traits::Tool, ToolContext};

use crate::tools::builtin::async_control::{
    build_output_response, common::no_such_task, AsyncTaskHelper, SharedAsyncRuntime,
};

/// Read the output of an async task.
pub struct AsyncOutputAction {
    helper: AsyncTaskHelper,
}

impl AsyncOutputAction {
    /// Create a tool bound to a specific runtime.
    ///
    /// Blocking reads are routed through `AsyncRuntime::wait_for_completion`;
    /// the runtime adapter backs that method with the per-agent `AsyncExecutor`.
    #[must_use]
    pub fn new(runtime: SharedAsyncRuntime) -> Self {
        Self {
            helper: AsyncTaskHelper::new(runtime),
        }
    }
}

#[async_trait]
impl Tool for AsyncOutputAction {
    fn name(&self) -> &'static str {
        "Async"
    }

    fn description(&self) -> String {
        "the `result` of `task_id`, or its `error`, and until there is a result what a command has printed (`partial_output`). `block: true` waits for the end, up to `timeout_ms`; `tail_lines` cuts the text."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "task_id from the receipt"
                },
                "block": {
                    "type": "boolean",
                    "description": "Wait for the task to end (default false)"
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "How long `block` waits (default 300000); the task keeps running"
                },
                "tail_lines": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Only the last N lines of what the tool returned or printed (default: all)"
                }
            },
            "required": ["task_id"]
        })
    }

    async fn execute(&self, params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        self.execute_with_context(params, &ToolContext::default_for_tool("Async"))
            .await
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let task_id = params
            .get("task_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Async action output requires 'task_id'"))?;
        let block = params
            .get("block")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let timeout_ms = params
            .get("timeout_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(5 * 60 * 1000);
        let tail_lines = params
            .get("tail_lines")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        let caller = ctx.acting_for();
        let mut task = self.helper.lookup_task(task_id, &caller).await;
        if block && task.as_ref().is_some_and(|task| !task.is_terminal()) {
            // A wait that cannot be made or runs out reports the task as it
            // then stands.
            let _ = self
                .helper
                .runtime_handle()
                .wait_for_completion(task_id, Duration::from_millis(timeout_ms), &caller)
                .await;
            task = self.helper.lookup_task(task_id, &caller).await;
        }
        let task = task.ok_or_else(|| no_such_task(task_id))?;
        Ok(build_output_response(&task, tail_lines))
    }
}
