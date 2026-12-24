//! `Cron action update` tool — patch mutable fields of a scheduled job
//!
//! Updates a `CronJob` through the [`CronRuntime`] port set by the
//! daemon at startup, like the sibling cron tools. Covers the fields an
//! agent legitimately changes after creation: `enabled` (pause/resume
//! without delete), `wake_on_completion` (result subscription — whether
//! each fire's outcome steers back into the creating session's inbox
//! (trunk fallback)), a message job's `model`, `when` and `message`,
//! and the schedule (`interval_ms`, `cron`, `timezone`, `idle_ms`).
//! Retuning in place keeps the job's id and creator, so a runtime-seeded
//! job keeps the behaviour the runtime attaches to its id (ADR-080,
//! ADR-083); deleting and re-creating it does not.

use crate::tools::delete::resolve_job;
use crate::tools::{
    calculate_next_run, parse_timezone, render_next_run, render_schedule, resolve_schedule_kind,
    JobPatch, RuntimeBinding, CRON_TEXT, IDLE_TEXT, ID_TEXT, INTERVAL_TEXT, LABEL_TEXT,
    MESSAGE_TEXT, MODEL_TEXT, TIMEZONE_TEXT, WAKE_TEXT, WHEN_TEXT,
};
use crate::ScheduleKind;
use async_trait::async_trait;
use peko_tools_core::exec::ToolContext;
use peko_tools_core::traits::Tool;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// `Cron action update` tool — patch a scheduled job's mutable fields
pub struct CronUpdateAction {
    runtime: RuntimeBinding,
}

impl CronUpdateAction {
    /// Bind the action to the runtime its domain tool resolves.
    pub(crate) fn bound(runtime: RuntimeBinding) -> Self {
        Self { runtime }
    }
}

/// `Cron action update` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronUpdateArgs {
    /// Job ID to update
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional label to update (alternative to `id`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Enable/disable the job
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Subscribe/unsubscribe the creating session's inbox (trunk fallback) to the job's
    /// result each fire (SpawnTool jobs only)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_on_completion: Option<bool>,
    /// Message jobs only: the configured model each fire runs on; an
    /// empty string returns the job to the principal's pinned model
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Message jobs only: when a due fire runs its turn (ADR-083)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<crate::FireWhen>,
    /// Message jobs only: the instruction each fire delivers
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// New recurring interval in milliseconds
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    /// New 5-field cron expression
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// IANA timezone for the cron expression
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// New quiet-stretch trigger in milliseconds
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
}

/// The schedule `args` asks for, given the job's current one: at most one
/// of `interval_ms`, `cron` and `idle_ms`; `timezone` alone moves a cron
/// job to another zone, and a new `cron` without `timezone` keeps the
/// job's zone. `None` leaves the schedule as it is.
fn resolve_new_schedule(
    args: &CronUpdateArgs,
    params: &serde_json::Value,
    current: &ScheduleKind,
) -> anyhow::Result<Option<ScheduleKind>> {
    let given = [
        args.interval_ms.is_some(),
        args.cron.is_some(),
        args.idle_ms.is_some(),
    ]
    .into_iter()
    .filter(|g| *g)
    .count();
    let current_tz = match current {
        ScheduleKind::Cron { tz, .. } => tz.clone(),
        _ => None,
    };
    if let Some(tz) = &args.timezone {
        if args.cron.is_none() {
            let ScheduleKind::Cron { expr, .. } = current else {
                anyhow::bail!(
                    "`timezone` applies to cron expressions; this job runs {}",
                    current.display()
                );
            };
            if given > 0 {
                anyhow::bail!(
                    "`timezone` applies to cron expressions, not `interval_ms` or `idle_ms`"
                );
            }
            parse_timezone(tz)?;
            return Ok(Some(ScheduleKind::Cron {
                expr: expr.clone(),
                tz: Some(tz.clone()),
            }));
        }
    }
    if given == 0 {
        return Ok(None);
    }
    let mut schedule_params = params.clone();
    if let (Some(_), None, Some(tz)) = (&args.cron, &args.timezone, &current_tz) {
        schedule_params["timezone"] = serde_json::json!(tz);
    }
    resolve_schedule_kind(&schedule_params).map(Some)
}

#[async_trait]
impl Tool for CronUpdateAction {
    fn name(&self) -> &'static str {
        "Cron"
    }

    fn description(&self) -> String {
        "Change a job in place, keeping its id, label and history. Takes any of `enabled`, `wake_on_completion`, `model`, `when`, `message`, one new schedule (`interval_ms`, `cron`, `idle_ms`), or `timezone` alone.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": ID_TEXT},
                "label": {"type": "string", "description": LABEL_TEXT},
                "enabled": {
                    "type": "boolean",
                    "description": "false pauses the job; true starts it again, also after 3 failed runs in a row paused it"
                },
                "wake_on_completion": {
                    "type": "boolean",
                    "description": WAKE_TEXT
                },
                "model": {
                    "type": "string",
                    "description": MODEL_TEXT
                },
                "when": {
                    "type": "string",
                    "enum": ["always", "attention", "quiet"],
                    "description": WHEN_TEXT
                },
                "message": {
                    "type": "string",
                    "minLength": 1,
                    "description": MESSAGE_TEXT
                },
                "interval_ms": {
                    "type": "integer",
                    "description": INTERVAL_TEXT
                },
                "cron": {
                    "type": "string",
                    "description": CRON_TEXT
                },
                "timezone": {
                    "type": "string",
                    "description": TIMEZONE_TEXT
                },
                "idle_ms": {
                    "type": "integer",
                    "description": IDLE_TEXT
                }
            },
            "allOf": [
                {"oneOf": [{"required": ["id"]}, {"required": ["label"]}]},
                {"anyOf": [
                    {"required": ["enabled"]}, {"required": ["wake_on_completion"]},
                    {"required": ["model"]}, {"required": ["when"]}, {"required": ["message"]},
                    {"required": ["interval_ms"]}, {"required": ["cron"]},
                    {"required": ["timezone"]}, {"required": ["idle_ms"]}
                ]}
            ]
        })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!(
            "Cron action update requires a peko context; use execute_with_context"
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
            .ok_or_else(|| anyhow::anyhow!("Cron action update requires a peko context"))?
            .clone();

        let runtime = self.runtime.resolve().ok_or_else(|| {
            anyhow::anyhow!(
                "Cron action update requires the daemon's cron runtime; not initialized"
            )
        })?;

        let args: CronUpdateArgs = serde_json::from_value(params.clone())
            .map_err(|e| anyhow::anyhow!("Invalid Cron action update arguments: {e}"))?;

        let asks_change = args.enabled.is_some()
            || args.wake_on_completion.is_some()
            || args.model.is_some()
            || args.when.is_some()
            || args.message.is_some()
            || args.interval_ms.is_some()
            || args.cron.is_some()
            || args.timezone.is_some()
            || args.idle_ms.is_some();
        if !asks_change {
            return Err(anyhow::anyhow!(
                "Cron action update requires at least one field to change: `enabled`, \
                 `wake_on_completion`, `model`, `when`, `message`, `interval_ms`, `cron`, \
                 `timezone`, or `idle_ms`"
            ));
        }

        let jobs = runtime.list_jobs().await?;
        let job = resolve_job(
            jobs.clone(),
            args.id.as_deref(),
            args.label.as_deref(),
            &principal_id,
            &ctx.acting_for(),
        )?;
        let job_id = job.id.clone();
        if args.enabled == Some(false) {
            if let Some(refusal) = crate::tools::seeded_job_refusal(&job_id, &ctx.acting_for()) {
                return Err(anyhow::anyhow!(refusal));
            }
        }
        let patch = JobPatch {
            enabled: args.enabled,
            wake_on_completion: args.wake_on_completion,
            model: args
                .model
                .as_deref()
                .map(|m| Some(m.trim().to_string()).filter(|m| !m.is_empty())),
            when: args.when,
            schedule: resolve_new_schedule(&args, &params, &job.schedule)?,
            message: args.message.clone(),
        };

        // ADR-078 D5: re-enabling a non-owner job counts against its
        // compartment's limit like creating one, and a new schedule
        // keeps to the non-owner cadence floor.
        if args.enabled == Some(true) || patch.schedule.is_some() {
            let mut job = job.clone();
            if args.enabled == Some(true) {
                job.enabled = true;
            }
            if let Some(schedule) = &patch.schedule {
                job.schedule = schedule.clone();
            }
            crate::tools::check_non_owner_job(&job, &jobs)?;
        }
        let owner = peko_subject::PrincipalId(principal_id);
        runtime.update_job(&owner, &job_id, &patch).await?;
        let mut out = json!({
            "updated": true,
            "id": job_id,
        });
        if let Some(enabled) = patch.enabled {
            out["enabled"] = json!(enabled);
        }
        if let Some(wake) = patch.wake_on_completion {
            out["wake_on_completion"] = json!(wake);
        }
        if let Some(model) = patch.model {
            out["model"] = json!(model);
        }
        if let Some(when) = patch.when {
            out["when"] = json!(when.as_str());
        }
        if let Some(schedule) = &patch.schedule {
            let next_run = calculate_next_run(schedule, chrono::Utc::now())?;
            out["schedule"] = render_schedule(schedule);
            out["next_run_at"] = render_next_run(schedule, next_run);
        }
        if patch.message.is_some() {
            out["message_replaced"] = json!(true);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(
        params: serde_json::Value,
        current: &ScheduleKind,
    ) -> anyhow::Result<Option<ScheduleKind>> {
        let args: CronUpdateArgs = serde_json::from_value(params.clone()).unwrap();
        resolve_new_schedule(&args, &params, current)
    }

    #[test]
    fn new_schedule_resolution() {
        let every = ScheduleKind::Every { every_ms: 600_000 };
        let berlin = ScheduleKind::Cron {
            expr: "0 9 * * *".into(),
            tz: Some("Europe/Berlin".into()),
        };

        assert_eq!(
            resolve(serde_json::json!({"enabled": true}), &every).unwrap(),
            None
        );
        assert_eq!(
            resolve(serde_json::json!({"interval_ms": 1_800_000}), &berlin).unwrap(),
            Some(ScheduleKind::Every {
                every_ms: 1_800_000
            })
        );
        assert_eq!(
            resolve(serde_json::json!({"cron": "0 3 * * *"}), &berlin).unwrap(),
            Some(ScheduleKind::Cron {
                expr: "0 3 * * *".into(),
                tz: Some("Europe/Berlin".into()),
            })
        );
        assert_eq!(
            resolve(serde_json::json!({"timezone": "Asia/Tokyo"}), &berlin).unwrap(),
            Some(ScheduleKind::Cron {
                expr: "0 9 * * *".into(),
                tz: Some("Asia/Tokyo".into()),
            })
        );
        assert_eq!(
            resolve(serde_json::json!({"idle_ms": 1_800_000}), &every).unwrap(),
            Some(ScheduleKind::Idle { minutes: 30 })
        );

        for (params, refusal) in [
            (
                serde_json::json!({"interval_ms": 60_000, "cron": "0 3 * * *"}),
                "`interval_ms` and `cron` were given",
            ),
            (
                serde_json::json!({"timezone": "Asia/Tokyo"}),
                "applies to cron",
            ),
            (
                serde_json::json!({"timezone": "Mars/Base"}),
                "applies to cron",
            ),
            (serde_json::json!({"cron": "not a cron"}), "Invalid cron"),
        ] {
            let error = resolve(params.clone(), &every).unwrap_err();
            assert!(error.to_string().contains(refusal), "{params}: {error}");
        }
        let error = resolve(serde_json::json!({"timezone": "Mars/Base"}), &berlin).unwrap_err();
        assert!(error.to_string().contains("Invalid timezone"), "{error}");
    }
}
