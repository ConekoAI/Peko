//! `Cron action delete` tool — cancel scheduled jobs
//!
//! Cancels a `CronJob` through the [`CronRuntime`] port set by the
//! daemon at startup. The tool does not speak to the daemon directly;
//! per the Phase 10 plan rule, built-in tools may not import daemon
//! state.
//!
//! Label and ID resolution are scoped to the current Principal from
//! the tool execution context.

use crate::tools::{CronJob, RuntimeBinding, ID_TEXT, LABEL_TEXT};
use async_trait::async_trait;
use peko_tools_core::exec::ToolContext;
use peko_tools_core::traits::Tool;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// `Cron action delete` tool — cancel scheduled jobs
pub struct CronDeleteAction {
    runtime: RuntimeBinding,
}

impl CronDeleteAction {
    /// Bind the action to the runtime its domain tool resolves.
    pub(crate) fn bound(runtime: RuntimeBinding) -> Self {
        Self { runtime }
    }
}

/// `Cron action delete` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronDeleteArgs {
    /// Job ID to cancel
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional label to cancel (alternative to `id`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[async_trait]
impl Tool for CronDeleteAction {
    fn name(&self) -> &'static str {
        "Cron"
    }

    fn description(&self) -> String {
        "Cancel a job.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        // `oneOf` is the right combinator here: callers must supply
        // exactly one of `id` or `label` (and supplying both is a usage
        // error, not a coercion case). `anyOf` would silently accept both,
        // which we want to surface. The previous schema used `anyOf` +
        // nested `required` — that's not a valid JSON Schema combination
        // and several validators reject it.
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
            "Cron action delete requires a peko context; use execute_with_context"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        // **Phase B.** Match jobs by the principal's stable DID rather
        // than its display name.
        let principal_id = ctx
            .principal_id
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Cron action delete requires a peko context"))?
            .clone();

        let runtime = self.runtime.resolve().ok_or_else(|| {
            anyhow::anyhow!(
                "Cron action delete requires the daemon's cron runtime; not initialized"
            )
        })?;

        let args: CronDeleteArgs = serde_json::from_value(params.clone())
            .map_err(|e| anyhow::anyhow!("Invalid Cron action delete arguments: {e}"))?;

        let job_id = resolve_job(
            runtime.list_jobs().await?,
            args.id.as_deref(),
            args.label.as_deref(),
            &principal_id,
            &ctx.acting_for(),
        )?
        .id;

        if let Some(refusal) = crate::tools::seeded_job_refusal(&job_id, &ctx.acting_for()) {
            return Err(anyhow::anyhow!(refusal));
        }
        let owner = peko_subject::PrincipalId(principal_id);
        runtime.delete_job(&owner, &job_id).await?;
        Ok(json!({
            "cancelled": true,
            "id": job_id,
        }))
    }
}

/// The job that `id` or `label` names among those `stamp` may see: the job
/// with that id, or else the one with that label, whichever field it came in.
pub(crate) fn resolve_job(
    jobs: Vec<CronJob>,
    id: Option<&str>,
    label: Option<&str>,
    principal_id: &str,
    stamp: &peko_tools_core::ActingFor,
) -> anyhow::Result<CronJob> {
    let wanted = [id, label]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .ok_or_else(|| anyhow::anyhow!("give the job's id or label; `list` shows them"))?;
    let mut jobs: Vec<CronJob> = jobs
        .into_iter()
        .filter(|j| j.principal_id.0 == principal_id && crate::tools::job_visible_to(j, stamp))
        .collect();
    if let Some(at) = jobs.iter().position(|j| j.id == wanted) {
        return Ok(jobs.swap_remove(at));
    }
    let labelled: Vec<&CronJob> = jobs.iter().filter(|j| j.name == wanted).collect();
    match labelled.as_slice() {
        [job] => Ok((*job).clone()),
        [] if jobs.is_empty() => anyhow::bail!("job '{wanted}' not found: you have no jobs"),
        [] => {
            let yours: Vec<String> = jobs
                .iter()
                .map(|j| format!("{} ({})", j.id, j.name))
                .collect();
            anyhow::bail!("job '{wanted}' not found. Your jobs: {}", yours.join(", "))
        }
        several => {
            let ids: Vec<&str> = several.iter().map(|j| j.id.as_str()).collect();
            anyhow::bail!(
                "{} jobs are labelled '{wanted}': {}. Pass one of these as `id`",
                ids.len(),
                ids.join(", ")
            )
        }
    }
}
