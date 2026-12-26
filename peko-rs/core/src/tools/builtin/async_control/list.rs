//! Async action list tool — list background tasks the calling run reaches.

use async_trait::async_trait;
use serde_json::json;

use peko_tools_core::{traits::Tool, ToolContext};

use crate::tools::builtin::async_control::build_list_response;
use crate::tools::builtin::async_control::{AsyncTaskHelper, SharedAsyncRuntime};

/// List the async tasks the calling run reaches.
pub struct AsyncListAction {
    helper: AsyncTaskHelper,
}

impl AsyncListAction {
    /// Create a tool bound to a specific runtime.
    #[must_use]
    pub fn new(runtime: SharedAsyncRuntime) -> Self {
        Self {
            helper: AsyncTaskHelper::new(runtime),
        }
    }
}

#[async_trait]
impl Tool for AsyncListAction {
    fn name(&self) -> &'static str {
        "Async"
    }

    fn description(&self) -> String {
        "your tasks, optionally by `status_filter` and `tool_filter`. Without a label of its own, an Agent task is named by its session, a Bash one by its folder and command.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "status_filter": {
                    "type": "string",
                    "enum": ["pending", "running", "completed", "failed", "cancelled", "timed_out"],
                    "description": "Only tasks in this state"
                },
                "tool_filter": {
                    "type": "string",
                    "description": "Only tasks of this tool"
                }
            }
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
        let status_filter = params.get("status_filter").and_then(|v| v.as_str());
        let tool_filter = params.get("tool_filter").and_then(|v| v.as_str());
        let tasks = self
            .helper
            .list_tasks(status_filter, tool_filter, &ctx.acting_for())
            .await;
        Ok(build_list_response(tasks))
    }
}
