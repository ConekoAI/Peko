//! `Cron action create` tool — create scheduled jobs
//!
//! Schedules a `CronJob` through the [`CronRuntime`] port set by the
//! daemon at startup. The tool does not speak to the daemon directly;
//! per the Phase 10 plan rule, built-in tools may not import daemon
//! state.
//!
//! Two job shapes:
//! - `tool` + `params` → `SpawnTool` job: at fire time the daemon asks
//!   the `AsyncExecutor` to run `tool_name` with `tool_params`. Fixed
//!   dispatch; the invoked tool may itself call an LLM.
//! - `message` → `Send` job: at fire time the message lands in the
//!   creating session (trunk fallback) and runs a full agent turn, so the agent
//!   composes fresh output (and can use tools, e.g. ChannelSend) on
//!   every fire. LLM-driven; costs tokens per fire.

use crate::tools::{
    add_job_via_runtime, resolve_schedule_kind, RuntimeBinding, CRON_TEXT, IDLE_TEXT,
    INTERVAL_TEXT, LABEL_TEXT, MESSAGE_TEXT, MODEL_TEXT, TIMEZONE_TEXT, WAKE_TEXT, WHEN_TEXT,
};
use crate::{CronJob, CronJobAction};
use async_trait::async_trait;
use chrono::Utc;
use peko_tools_core::exec::ToolContext;
use peko_tools_core::traits::Tool;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

/// `Cron action create` tool — create scheduled jobs
pub struct CronCreateAction {
    runtime: RuntimeBinding,
}

impl CronCreateAction {
    /// Bind the action to the runtime its domain tool resolves.
    pub(crate) fn bound(runtime: RuntimeBinding) -> Self {
        Self { runtime }
    }
}

/// `Cron action create` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CronCreateArgs {
    /// Tool name to invoke at fire time. Mutually exclusive with `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Instruction delivered to the creating session (trunk fallback) at fire time,
    /// running a full agent turn (dynamic, LLM-driven output). Mutually
    /// exclusive with `tool`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `message` jobs only: the configured model each fire's turn runs
    /// on instead of the principal's pinned model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `message` jobs only: `"attention"` skips a due fire's turn when
    /// nothing waits on the principal (ADR-083); `"quiet"` holds a due
    /// fire until nobody has talked to the principal for a while
    /// (ADR-080 D9); `"always"` (the default) runs every fire.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<crate::FireWhen>,
    /// Tool-call parameters for the scheduled `tool` call. Defaults to `{}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
    /// Whether to post a steer message into the creating session's inbox (trunk fallback)
    /// when the scheduled run completes (default `false`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_on_completion: Option<bool>,
    /// `SpawnTool`-only. Optional per-run time limit in seconds; `None`
    /// runs uncapped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Human-readable label for the job
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Cron expression (5-field)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// Relative delay for a one-shot job (e.g. "90s", "5m", "1h").
    /// Resolved to an absolute `at` timestamp at registration time, so
    /// the caller never does clock arithmetic
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<String>,
    /// Time for a one-shot job, with an offset or in `timezone`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Interval in milliseconds for recurring jobs
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    /// IANA timezone for `cron` and `at` (default: this machine's)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Quiet time in milliseconds (nobody talking to the principal)
    /// before triggering; fires once per quiet stretch
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
}

/// Derive `delete_after_run` from the caller's one-shot hints and the
/// schedule shape. Precedence: explicit `one_shot: true` → one-shot;
/// otherwise an `at` schedule — which can only ever fire once —
/// defaults to one-shot (without this a fired `at` job whose model
/// caller passed no recurrence hint parks on the 100-year sentinel
/// forever; 2026-08-08 round-4 verification finding).
fn resolve_one_shot(params: &serde_json::Value, schedule: &crate::ScheduleKind) -> bool {
    params
        .get("one_shot")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || matches!(schedule, crate::ScheduleKind::At { .. })
}

#[async_trait]
impl Tool for CronCreateAction {
    fn name(&self) -> &'static str {
        "Cron"
    }

    fn description(&self) -> String {
        r#"Schedule work, with one schedule: `delay`, `at`, `cron`, `interval_ms` or `idle_ms`. A `message` job delivers an instruction to you at each fire and runs a full turn (a model call per fire). A `tool` + `params` job makes that exact call at each fire with no model call of its own. The `peko` skill's `schedules` page says how runs are spaced and what each kind of job costs."#.to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "message": {
                    "type": "string",
                    "minLength": 1,
                    "description": MESSAGE_TEXT
                },
                "model": {
                    "type": "string",
                    "minLength": 1,
                    "description": MODEL_TEXT
                },
                "when": {
                    "type": "string",
                    "enum": ["always", "attention", "quiet"],
                    "description": WHEN_TEXT
                },
                "tool": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Tool each fire calls with `params`, e.g. Agent, Bash, ChannelSend; not with `message`"
                },
                "params": {
                    "type": "object",
                    "description": "Parameters for `tool` (default {})"
                },
                "wake_on_completion": {
                    "type": "boolean",
                    "description": WAKE_TEXT
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "Tool jobs only: limit of each run in seconds (default none)"
                },
                "one_shot": {
                    "type": "boolean",
                    "default": false,
                    "description": "Delete the job after its first fire (at and delay jobs always do)"
                },
                "label": {
                    "type": "string",
                    "description": LABEL_TEXT
                },
                "cron": {
                    "type": "string",
                    "description": CRON_TEXT
                },
                "at": {
                    "type": "string",
                    "description": "A future time for a one-shot, e.g. 2026-12-03T16:00 (in `timezone`), or with an offset"
                },
                "delay": {
                    "type": "string",
                    "description": "One-shot in this long: \"90s\", \"5m\", \"1h\", \"1d\""
                },
                "interval_ms": {
                    "type": "integer",
                    "description": INTERVAL_TEXT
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
                {"oneOf": [{"required": ["message"]}, {"required": ["tool"]}]},
                {"oneOf": [
                    {"required": ["delay"]}, {"required": ["at"]},
                    {"required": ["interval_ms"]}, {"required": ["cron"]},
                    {"required": ["idle_ms"]}
                ]}
            ]
        })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!(
            "Cron action create requires a peko context; use execute_with_context"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        // **Phase B.** CronJob is keyed by the principal's stable DID,
        // not its display name. The ToolContext exposes both; we use the
        // DID so the schedule's identity survives renames.
        let principal_id = ctx
            .principal_id
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Cron action create requires a peko context"))?
            .clone();

        let runtime = self.runtime.resolve().ok_or_else(|| {
            anyhow::anyhow!(
                "Cron action create requires the daemon's cron runtime; not initialized"
            )
        })?;

        // Parse known fields first for better error messages, then fall back
        // to the flexible parameter resolution used by the legacy cron tool.
        let args: CronCreateArgs = serde_json::from_value(params.clone())
            .map_err(|e| anyhow::anyhow!("Invalid Cron action create arguments: {e}"))?;

        let mut note = None;
        let action = match (args.tool.clone(), args.message.clone()) {
            (Some(_), Some(_)) => {
                anyhow::bail!("Cron action create: `tool` and `message` are mutually exclusive");
            }
            (Some(_), None) if args.model.is_some() => {
                anyhow::bail!(
                    "Cron action create: `model` applies to `message` jobs; a `tool` job runs \
                     a fixed tool call (give the tool its own model parameter, if it has one)"
                );
            }
            (Some(_), None) if args.when.is_some() => {
                anyhow::bail!(
                    "Cron action create: `when` applies to `message` jobs; a `tool` job runs \
                     no turn"
                );
            }
            (Some(tool_name), None) => {
                if tool_name.trim().is_empty() {
                    anyhow::bail!("Cron action create `tool` must be a non-empty tool name");
                }
                let (tool_params, about_tool) = runtime
                    .check_tool_params(
                        ctx,
                        &tool_name,
                        args.params.clone().unwrap_or_else(|| serde_json::json!({})),
                    )
                    .await
                    .map_err(|e| anyhow::anyhow!("Cron action create: {e}"))?;
                note = about_tool;
                CronJobAction::SpawnTool {
                    tool_name,
                    tool_params,
                    wake_on_completion: args.wake_on_completion,
                    timeout_secs: args.timeout_secs,
                }
            }
            (None, Some(message)) => {
                if message.trim().is_empty() {
                    anyhow::bail!("Cron action create `message` must be non-empty");
                }
                // An empty `params` or a false `wake_on_completion` asks for
                // what a message job does anyway.
                let params = args.params.as_ref().filter(|p| **p != json!({}));
                let tool_only: Vec<&str> = [
                    ("`params`", params.is_some()),
                    (
                        "`wake_on_completion`",
                        args.wake_on_completion == Some(true),
                    ),
                    ("`timeout_secs`", args.timeout_secs.is_some()),
                ]
                .into_iter()
                .filter_map(|(field, given)| given.then_some(field))
                .collect();
                if !tool_only.is_empty() {
                    anyhow::bail!(
                        "Cron action create: {} applies to `tool` jobs only; a `message` job \
                         runs a turn, so leave it out",
                        tool_only.join(", ")
                    );
                }
                // `target: None` is the trunk route (Phase 7: the only
                // destination); the fire lands as a user message in the
                // principal's own session and runs a full agent turn.
                CronJobAction::Send {
                    message,
                    target: None,
                    model: args.model.clone().filter(|m| !m.trim().is_empty()),
                    when: args.when,
                }
            }
            (None, None) => {
                anyhow::bail!(
                    "Cron action create requires either `tool` (+ optional `params`) for a fixed tool call, \
                     or `message` for an LLM-driven agent turn at fire time"
                );
            }
        };

        let schedule = resolve_schedule_kind(&params)?;
        let delete_after_run = resolve_one_shot(&params, &schedule);
        let label = params
            .get("label")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| format!("cron-{}", Uuid::new_v4().simple()));

        // Generate the job ID + compute next_run here. `next_run` is
        // best-effort — the daemon cron engine re-evaluates on its own
        // clock, but we precompute so the `add_job_via_runtime` response
        // shape can include a `next_run_at` field immediately.
        let job_id = format!("cron_{}", Uuid::new_v4().simple());
        let next_run = crate::tools::calculate_next_run(&schedule, chrono::Utc::now())?;

        let job = CronJob {
            id: job_id,
            name: label,
            principal_id: peko_subject::PrincipalId(principal_id.clone()),
            schedule,
            action,
            delete_after_run,
            enabled: true,
            created_at: Utc::now(),
            next_run,
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            // Record the creating session: at fire time the job runs
            // with it as the caller (relative paths, attribution, and
            // message-job delivery all follow it). Trunk-context calls
            // carry the trunk id here, which is the default anyway.
            origin_session: ctx.session_id.clone(),
            // ADR-078 D5: the job fires as the run that created it.
            created_by: Some(ctx.acting_for()),
        };
        crate::tools::check_non_owner_job(&job, &runtime.list_jobs().await?)?;
        let mut created = add_job_via_runtime(&runtime, job).await?;
        if let Some(note) = note {
            created["note"] = note.into();
        }
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 3: `target` parsed through the typed args struct, and the
    /// value validator (shared with the DTO deserializer) rejected
    /// unknown targets before any job was built. **Removed in Sprint 7
    /// Commit D** — `CronCreateArgs::target` is gone (and so is
    /// `validate_send_target` from this module's imports). The CLI's
    /// `peko cron add --target` continues to call `validate_send_target`
    /// on the CLI side; see `peko-rs/cli/src/commands/cron.rs`.
    ///
    /// Round-4 verification finding (2026-08-08): `at` jobs must default
    /// to one-shot when the caller passes no recurrence hint — a fired
    /// `at` job can never fire again, so a recurring default parks it on
    /// the 100-year sentinel forever. Explicit hints always win.
    #[test]
    fn test_resolve_one_shot_derivation() {
        let at = crate::ScheduleKind::At {
            at: "2099-01-01T00:00:00Z".to_string(),
        };
        let every = crate::ScheduleKind::Every { every_ms: 60_000 };

        // No hints: at → one-shot, interval → recurring.
        assert!(resolve_one_shot(&serde_json::json!({}), &at));
        assert!(!resolve_one_shot(&serde_json::json!({}), &every));

        // Explicit `one_shot: true` beats the schedule-derived default.
        assert!(resolve_one_shot(
            &serde_json::json!({"one_shot": true}),
            &every
        ));
    }

    /// `delay` resolves to an absolute future one-shot `at` at
    /// registration time (2026-08-08 round-4 finding: model-generated
    /// RFC3339 arithmetic was the top turn-cost driver).
    #[test]
    fn test_resolve_schedule_delay() {
        // Happy path: future At, one-shot via the At default.
        let params = serde_json::json!({"delay": "90s"});
        let schedule = resolve_schedule_kind(&params).unwrap();
        let crate::ScheduleKind::At { at } = &schedule else {
            panic!("delay must resolve to At, got {schedule:?}");
        };
        let at = chrono::DateTime::parse_from_rfc3339(at).unwrap();
        let delta = at.timestamp() - chrono::Utc::now().timestamp();
        assert!(
            (80..=100).contains(&delta),
            "expected ~90s out, got {delta}s"
        );
        assert!(resolve_one_shot(&serde_json::json!({}), &schedule));

        // Conflict with an explicit schedule field is rejected.
        let params = serde_json::json!({"delay": "5m", "interval_ms": 60_000});
        assert!(resolve_schedule_kind(&params).is_err());

        // Garbage and zero durations are rejected.
        let params = serde_json::json!({"delay": "soon"});
        assert!(resolve_schedule_kind(&params).is_err());
        let params = serde_json::json!({"delay": "0s"});
        assert!(resolve_schedule_kind(&params).is_err());

        // A number alone could mean milliseconds, seconds or minutes.
        for delay in ["60000", "5"] {
            let error = resolve_schedule_kind(&serde_json::json!({"delay": delay})).unwrap_err();
            assert!(error.to_string().contains("needs a unit"), "{error}");
        }

        // A delay past the last date there is.
        let params = serde_json::json!({"delay": "200000000000d"});
        let error = resolve_schedule_kind(&params).unwrap_err();
        assert!(error.to_string().contains("Invalid duration"), "{error}");

        // No delay → falls through to the explicit schedule fields.
        let schedule = resolve_schedule_kind(&serde_json::json!({"interval_ms": 60_000})).unwrap();
        assert!(matches!(
            schedule,
            crate::ScheduleKind::Every { every_ms: 60_000 }
        ));
    }
}
