//! Async action status tool — query the status of a background task.

use async_trait::async_trait;
use serde_json::json;

use peko_tools_core::{traits::Tool, ToolContext};

use crate::tools::builtin::async_control::{
    build_status_response, common::no_such_task, AsyncTaskHelper, SharedAsyncRuntime,
};

/// Query the status of an async task.
pub struct AsyncStatusAction {
    helper: AsyncTaskHelper,
}

impl AsyncStatusAction {
    /// Create a tool bound to a specific runtime.
    #[must_use]
    pub fn new(runtime: SharedAsyncRuntime) -> Self {
        Self {
            helper: AsyncTaskHelper::new(runtime),
        }
    }
}

#[async_trait]
impl Tool for AsyncStatusAction {
    fn name(&self) -> &'static str {
        "Async"
    }

    fn description(&self) -> String {
        "the state, times and error of `task_id`, without its output.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": {
                    "type": "string",
                    "description": "task_id from the receipt"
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
            .ok_or_else(|| anyhow::anyhow!("Async action status requires 'task_id'"))?;

        let task = self.helper.lookup_task(task_id, &ctx.acting_for()).await;
        let task = task.ok_or_else(|| no_such_task(task_id))?;
        Ok(build_status_response(&task))
    }
}
