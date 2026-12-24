//! Async domain tool. Action handlers remain private to this domain.

use super::{
    AsyncListAction, AsyncOutputAction, AsyncSpawnAction, AsyncStatusAction, AsyncStopAction,
    SharedAsyncRuntime,
};
use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::Value;

/// Runs tools in the background and looks after what runs there.
pub struct AsyncTool {
    spawn: AsyncSpawnAction,
    output: AsyncOutputAction,
    status: AsyncStatusAction,
    list: AsyncListAction,
    stop: AsyncStopAction,
}

impl AsyncTool {
    /// Bind the domain tool to its existing runtime.
    pub fn new(runtime: SharedAsyncRuntime) -> Self {
        Self {
            spawn: AsyncSpawnAction::new(runtime.clone()),
            output: AsyncOutputAction::new(runtime.clone()),
            status: AsyncStatusAction::new(runtime.clone()),
            list: AsyncListAction::new(runtime.clone()),
            stop: AsyncStopAction::new(runtime),
        }
    }

    fn handler(&self, params: &Value) -> anyhow::Result<&dyn Tool> {
        match params.get("action").and_then(Value::as_str) {
            Some("spawn") => Ok(&self.spawn),
            Some("output") => Ok(&self.output),
            Some("status") => Ok(&self.status),
            Some("list") => Ok(&self.list),
            Some("stop") => Ok(&self.stop),
            _ => anyhow::bail!("Async requires a supported action"),
        }
    }
}

#[async_trait]
impl Tool for AsyncTool {
    fn name(&self) -> &str {
        "Async"
    }
    fn description(&self) -> String {
        let mut description =
            "Run a tool in the background, or look after what runs there.\n".to_string();
        for (action, handler) in [
            ("spawn", &self.spawn as &dyn Tool),
            ("output", &self.output),
            ("status", &self.status),
            ("list", &self.list),
            ("stop", &self.stop),
        ] {
            description.push_str(&format!("- {action}: {}\n", handler.description()));
        }
        description.push_str(
            "\nAny call still running after 10 minutes, or when someone writes to you while it \
             runs, moves to the background: you get a receipt with a `task_id`, and its result \
             comes to this session. A long result arrives cut; `output` gives all of it for about \
             a day. Outside owner runs only this conversation's tasks are there.",
        );
        description
    }
    fn parameters(&self) -> Value {
        peko_tools_core::schema::action_schema(&[
            ("spawn", self.spawn.parameters()),
            ("output", self.output.parameters()),
            ("status", self.status.parameters()),
            ("list", self.list.parameters()),
            ("stop", self.stop.parameters()),
        ])
    }
    fn parallelizable(&self) -> bool {
        true
    }
    async fn execute(&self, params: Value) -> anyhow::Result<Value> {
        self.handler(&params)?.execute(params).await
    }
    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        self.handler(&params)?
            .execute_with_context(params, ctx)
            .await
    }
}
