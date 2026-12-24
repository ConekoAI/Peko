//! `Cron action trigger` tool — fire a scheduled job immediately
//!
//! Fires a `CronJob` out of schedule through the [`CronRuntime`] port.
//! The daemon routes the fire through `CronEngine::execute_job_for_id`,
//! so manual fires share the scheduled-fire coalescing rule (a fire
//! against a running job returns the in-flight run id instead of
//! double-firing) and land in the same run history.

use crate::tools::delete::resolve_job;
use crate::tools::{RuntimeBinding, ID_TEXT, LABEL_TEXT};
use async_trait::async_trait;
use peko_tools_core::exec::ToolContext;
use peko_tools_core::traits::Tool;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// `Cron action trigger` tool — fire a scheduled job now
pub struct CronTriggerAction {
    runtime: RuntimeBinding,
}

impl CronTriggerAction {
    /// Bind the action to the runtime its domain tool resolves.
    pub(crate) fn bound(runtime: RuntimeBinding) -> Self {
        Self { runtime }
    }
}

/// `Cron action trigger` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronTriggerArgs {
    /// Job ID to fire
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional label to fire (alternative to `id`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[async_trait]
impl Tool for CronTriggerAction {
    fn name(&self) -> &'static str {
        "Cron"
    }

    fn description(&self) -> String {
        r"Fire a job now, even when it is disabled. It runs in the background; read the outcome with `history`.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": ID_TEXT},
                "label": {"type": "string", "description": LABEL_TEXT}
            },
            "oneOf": [
                { "required": ["id"] },
                { "required": ["label"] }
            ]
        })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!(
            "Cron action trigger requires a peko context; use execute_with_context"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let principal_id = ctx
            .principal_id
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Cron action trigger requires a peko context"))?
            .clone();

        let runtime = self.runtime.resolve().ok_or_else(|| {
            anyhow::anyhow!(
                "Cron action trigger requires the daemon's cron runtime; not initialized"
            )
        })?;

        let args: CronTriggerArgs = serde_json::from_value(params.clone())
            .map_err(|e| anyhow::anyhow!("Invalid Cron action trigger arguments: {e}"))?;

        let job_id = resolve_job(
            runtime.list_jobs().await?,
            args.id.as_deref(),
            args.label.as_deref(),
            &principal_id,
            &ctx.acting_for(),
        )?
        .id;

        let owner = peko_subject::PrincipalId(principal_id);
        let run_id = runtime.trigger_job(&owner, &job_id).await?;
        Ok(json!({
            "triggered": true,
            "id": job_id,
            "run_id": run_id,
            "note": "the job is running in the background; check the outcome with Cron action history",
        }))
    }
}
