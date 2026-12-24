//! Cron domain tool. Action handlers remain private to this domain.

use super::{
    CronCreateAction, CronDeleteAction, CronHistoryAction, CronListAction, CronRuntime,
    CronTriggerAction, CronUpdateAction, RuntimeBinding,
};
use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::Value;
use std::sync::Arc;

/// Manage principal-owned scheduled jobs: create, list, delete, update, trigger, or history. Create schedules a message or a tool invocation; identify existing jobs by id or label.
pub struct CronTool {
    create: CronCreateAction,
    list: CronListAction,
    delete: CronDeleteAction,
    update: CronUpdateAction,
    trigger: CronTriggerAction,
    history: CronHistoryAction,
}

impl CronTool {
    /// Dispatch to the daemon-installed runtime, resolved per call so the
    /// catalog can be installed before daemon startup completes.
    pub fn new() -> Self {
        Self::with_binding(RuntimeBinding::default())
    }

    /// Dispatch to `runtime` instead of the daemon-installed slot.
    pub fn with_runtime(runtime: Arc<dyn CronRuntime>) -> Self {
        Self::with_binding(RuntimeBinding(Some(runtime)))
    }

    fn with_binding(runtime: RuntimeBinding) -> Self {
        Self {
            create: CronCreateAction::bound(runtime.clone()),
            list: CronListAction::bound(runtime.clone()),
            delete: CronDeleteAction::bound(runtime.clone()),
            update: CronUpdateAction::bound(runtime.clone()),
            trigger: CronTriggerAction::bound(runtime.clone()),
            history: CronHistoryAction::bound(runtime),
        }
    }

    fn handler(&self, params: &Value) -> anyhow::Result<&dyn Tool> {
        match params.get("action").and_then(Value::as_str) {
            Some("create") => Ok(&self.create),
            Some("list") => Ok(&self.list),
            Some("delete") => Ok(&self.delete),
            Some("update") => Ok(&self.update),
            Some("trigger") => Ok(&self.trigger),
            Some("history") => Ok(&self.history),
            _ => anyhow::bail!("Cron requires a supported action"),
        }
    }
}

impl Default for CronTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for CronTool {
    fn name(&self) -> &str {
        "Cron"
    }
    fn description(&self) -> String {
        let mut description = format!(
            "Your scheduled jobs. The runtime's own jobs ({}) are deleted or paused only when your owner asks in a message of their own; retune them with `update`.",
            crate::SEEDED_JOB_IDS.join(", ")
        );
        description.push_str(&format!(
            "\n\nAction create:\n{}",
            self.create.description()
        ));
        description.push_str(&format!("\n\nAction list:\n{}", self.list.description()));
        description.push_str(&format!(
            "\n\nAction delete:\n{}",
            self.delete.description()
        ));
        description.push_str(&format!(
            "\n\nAction update:\n{}",
            self.update.description()
        ));
        description.push_str(&format!(
            "\n\nAction trigger:\n{}",
            self.trigger.description()
        ));
        description.push_str(&format!(
            "\n\nAction history:\n{}",
            self.history.description()
        ));
        description
    }
    fn parameters(&self) -> Value {
        peko_tools_core::schema::action_schema(&[
            ("create", self.create.parameters()),
            ("list", self.list.parameters()),
            ("delete", self.delete.parameters()),
            ("update", self.update.parameters()),
            ("trigger", self.trigger.parameters()),
            ("history", self.history.parameters()),
        ])
    }
    /// F33: cron DB write — opt out of parallel dispatch. Concurrent
    /// creates with the same job name race on the uniqueness check;
    /// interleaving a create with a delete by id can land half-applied.
    fn parallelizable(&self) -> bool {
        false
    }
    /// `job_id`, the name runs and logs give it, is read as `id`.
    async fn resolve_call(
        &self,
        params: &Value,
        _ctx: &ToolContext,
    ) -> anyhow::Result<Option<Value>> {
        let mut out = params.clone();
        let Some(id) = out.as_object_mut().and_then(|p| p.remove("job_id")) else {
            return Ok(None);
        };
        if !id.is_null() {
            if out.get("id").is_some_and(|other| !other.is_null()) {
                anyhow::bail!("Cron: name the job once, in `id`; the call has `id` and `job_id`");
            }
            out["id"] = id;
        }
        Ok(Some(out))
    }
    async fn execute(&self, params: Value) -> anyhow::Result<Value> {
        self.handler(&params)?.execute(params).await
    }
    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        let params = self.resolve_call(&params, ctx).await?.unwrap_or(params);
        self.handler(&params)?
            .execute_with_context(params, ctx)
            .await
    }
}
