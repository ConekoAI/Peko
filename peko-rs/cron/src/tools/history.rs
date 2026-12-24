//! `Cron action history` tool — read a scheduled job's run history
//!
//! Reads `CronRun` rows (status, timestamps, output, error) through the
//! [`CronRuntime`] port. The data already lives in the principal's
//! schedule file (1000-run retention cap); this tool is the agent-facing
//! reader so "why did my reminder not fire / fail" is answerable without
//! shelling out to the schedule file.

use crate::tools::delete::resolve_job;
use crate::tools::{RuntimeBinding, ID_TEXT, LABEL_TEXT};
use async_trait::async_trait;
use peko_tools_core::exec::ToolContext;
use peko_tools_core::traits::Tool;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// `Cron action history` tool — read a scheduled job's run history
pub struct CronHistoryAction {
    runtime: RuntimeBinding,
}

impl CronHistoryAction {
    /// Bind the action to the runtime its domain tool resolves.
    pub(crate) fn bound(runtime: RuntimeBinding) -> Self {
        Self { runtime }
    }
}

/// `Cron action history` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronHistoryArgs {
    /// Job ID to read history for
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional label (alternative to `id`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Max runs to return (most recent first). Defaults to 10, capped at 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[async_trait]
impl Tool for CronHistoryAction {
    fn name(&self) -> &'static str {
        "Cron"
    }

    fn description(&self) -> String {
        r"A job's runs, newest first: status, start and finish times, output, and error. A one-shot job deletes itself after firing: read its runs by the `id` create returned.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": ID_TEXT},
                "label": {"type": "string", "description": LABEL_TEXT},
                "limit": {
                    "type": "integer",
                    "description": "Runs to return (default 10, at most 50)"
                }
            },
            "oneOf": [
                { "required": ["id"] },
                { "required": ["label"] }
            ]
        })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!(
            "Cron action history requires a peko context; use execute_with_context"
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
            .ok_or_else(|| anyhow::anyhow!("Cron action history requires a peko context"))?
            .clone();

        let runtime = self.runtime.resolve().ok_or_else(|| {
            anyhow::anyhow!(
                "Cron action history requires the daemon's cron runtime; not initialized"
            )
        })?;

        let args: CronHistoryArgs = serde_json::from_value(params.clone())
            .map_err(|e| anyhow::anyhow!("Invalid Cron action history arguments: {e}"))?;

        // Fired one-shot jobs delete themselves but keep their runs, so an
        // id is looked up in the history too, not only among live jobs.
        // ADR-078: a non-owner run reads only its own conversation's live
        // jobs; a deleted job's history belongs to the owner.
        let owner = peko_subject::PrincipalId(principal_id.clone());
        let stamp = ctx.acting_for();
        let job_id = match args.id.as_deref() {
            Some(id)
                if !id.is_empty()
                    && stamp.is_owner()
                    && runtime.owns_job_history(&owner, id).await? =>
            {
                id.to_string()
            }
            id => {
                resolve_job(
                    runtime.list_jobs().await?,
                    id,
                    args.label.as_deref(),
                    &principal_id,
                    &stamp,
                )?
                .id
            }
        };

        let limit = args.limit.unwrap_or(10).clamp(1, 50);
        let runs = runtime.run_history(&owner, &job_id, limit).await?;
        Ok(json!({
            "id": job_id,
            "count": runs.len(),
            "runs": runs,
        }))
    }
}
