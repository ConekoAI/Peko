//! Cron scheduling tool, runtime port, and persistent job DTOs.
//!
//! Cron has six explicit actions. Private action handlers call CronRuntime;
//! the daemon implements that port without a dependency back to core.

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use peko_subject::PrincipalId;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

use crate::CronRun;

/// How many failed runs in a row pause a job whose `max_retries` is
/// `None`.
pub const DEFAULT_MAX_RETRIES: u32 = 3;

/// The only accepted value for [`CronJobAction::Send`]'s `target`
/// field: route the fired turn into the principal's trunk session
/// `root:self` instead of the default per-owner cron session
/// `root:cron:{owner}` (Phase 3, 2026-08-15).
pub const SEND_TARGET_TRUNK: &str = "trunk";

/// Validate a [`CronJobAction::Send`] `target` value supplied by a
/// caller (CLI flag, tool param). `None` (default routing) and
/// `"trunk"` are accepted; anything else is a structured error. The
/// serde deserializer below applies the same rule at JSON load time;
/// this helper covers the struct-literal construction paths that
/// bypass serde.
pub fn validate_send_target(target: &Option<String>) -> Result<()> {
    match target.as_deref() {
        None | Some(SEND_TARGET_TRUNK) => Ok(()),
        Some(other) => anyhow::bail!(
            "invalid cron Send target '{other}': only \"{SEND_TARGET_TRUNK}\" is supported"
        ),
    }
}

/// Serde field deserializer for [`CronJobAction::Send`]'s `target`:
/// applies [`validate_send_target`] at load time so a hand-edited
/// `cron.json` with an unknown target fails loudly instead of silently
/// misrouting a turn.
fn deserialize_send_target<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    validate_send_target(&value).map_err(serde::de::Error::custom)?;
    Ok(value)
}

/// Minimum interval for a trunk-targeted keepalive Send job: 60s
/// (Phase 3b, 2026-08-15).
///
/// A `Send` job fires a real agent turn in the principal's trunk
/// session `root:self` on every tick — each tick is a full LLM
/// round-trip over the trunk's growing history. An `Every { every_ms
/// }` schedule with no floor is a runaway token-burn anti-pattern
/// (PEKO.md "Violates K"), so creation refuses intervals below this
/// constant. One-shot `At`, `Cron` expressions, and `Idle` schedules
/// are exempt: their cadence is explicit, not a bare self-poke loop.
///
/// Phase 7 (2026-08-17): the trunk is the DEFAULT Send target
/// (`target: None` and `Some("trunk")` are the same route), so the
/// floor applies to both.
pub const TRUNK_MIN_INTERVAL_MS: u64 = 60_000;

/// Enforce [`TRUNK_MIN_INTERVAL_MS`] on trunk-bound Send jobs with
/// an `Every` schedule. Since Phase 7 every Send job is trunk-bound
/// (`None` and `"trunk"` are the same destination); other actions and
/// schedule kinds pass through unchanged. Called from
/// `CronScheduler::add_job` so every creation surface (CLI `peko cron
/// add`, the `Cron action create` tool, in-process construction) funnels
/// through it.
pub fn validate_trunk_send_interval(
    schedule: &ScheduleKind,
    target: &Option<String>,
) -> Result<()> {
    if let Some(t) = target.as_deref() {
        if t != SEND_TARGET_TRUNK {
            // Unknown targets are rejected by `validate_send_target`;
            // the floor only concerns trunk-bound jobs.
            return Ok(());
        }
    }
    if let ScheduleKind::Every { every_ms } = schedule {
        if *every_ms < TRUNK_MIN_INTERVAL_MS {
            anyhow::bail!(
                "cron Send (trunk target) with an interval schedule requires \
                 every_ms >= {TRUNK_MIN_INTERVAL_MS} ({}s); got {every_ms}ms. \
                 A faster self-targeted keepalive burns tokens on every tick with no external \
                 input — use a cron expression or a one-shot 'at' for sub-minute timing.",
                TRUNK_MIN_INTERVAL_MS / 1000,
            );
        }
    }
    Ok(())
}

// ─── DTOs (canonical home; root re-exports these) ─────────────────

/// Schedule kinds for cron jobs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleKind {
    /// One-shot at specific time.
    At { at: String },
    /// Recurring interval in milliseconds.
    Every { every_ms: u64 },
    /// Cron expression with optional timezone.
    Cron { expr: String, tz: Option<String> },
    /// Trigger once per quiet stretch: when nobody has talked to the
    /// Principal for N minutes (see [`crate::idle`]).
    Idle { minutes: u64 },
}

impl ScheduleKind {
    /// Get display name for the schedule.
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::At { at } => format!("at {at}"),
            Self::Every { every_ms } => {
                let secs = every_ms / 1000;
                if secs < 60 {
                    format!("every {secs}s")
                } else if secs < 3600 {
                    format!("every {}m", secs / 60)
                } else {
                    format!("every {}h", secs / 3600)
                }
            }
            Self::Cron { expr, tz } => {
                if let Some(tz) = tz {
                    format!("cron '{expr}' ({tz})")
                } else {
                    format!("cron '{expr}'")
                }
            }
            Self::Idle { minutes } => {
                format!("idle {minutes}m")
            }
        }
    }
}

/// What a cron job does when it fires.
///
/// Two shapes:
/// - [`Self::Send`] — at fire time the daemon delivers `message` to the
///   principal's trunk session as a user-message and runs a full agent
///   turn (LLM-driven, dynamic output; the agent answers via
///   ChannelSend). Written by `Cron action create` with `message` (and formerly
///   by the retired `peko cron add` CLI).
/// - [`Self::SpawnTool`] — at fire time the daemon asks the
///   `AsyncExecutor` to run `tool_name` with `tool_params` (fixed
///   dispatch; the invoked tool may itself call an LLM). Written by
///   `Cron action create` with `tool` + `params`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CronJobAction {
    /// Deliver a user-message to the Principal's owner root session.
    ///
    /// `target` (Phase 3, 2026-08-15) selects the destination session:
    /// `None` (the default — and the only value pre-Phase-3 jobs can
    /// carry) preserves the legacy behavior exactly: the turn lands in
    /// the per-owner cron session `root:cron:{owner}` and the outcome
    /// is cross-posted as a note to `root:{owner}`. `"trunk"` routes
    /// the turn into the principal's forever-continuous self session
    /// `root:self` (no separate conversation projection — the turn
    /// already IS in the principal's own session). No other value
    /// is accepted (see [`validate_send_target`]).
    Send {
        message: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_send_target"
        )]
        target: Option<String>,
        /// Configured model id the turn runs on instead of the
        /// principal's pinned model (`None` keeps the pinned one). Lets a
        /// routine job such as the daily memory pass use a cheaper model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// When a due fire starts a turn (ADR-083). `None` reads as
        /// [`FireWhen::Always`], except for the runtime's own keepalive
        /// (the engine decides that case).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<FireWhen>,
    },
    /// Schedule an async tool run attributed to the Principal's root.
    SpawnTool {
        tool_name: String,
        #[serde(default)]
        tool_params: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wake_on_completion: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
}

/// When a due `Send` fire starts a turn (ADR-083).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FireWhen {
    /// Every due fire runs a turn.
    Always,
    /// A due fire runs a turn only when something waits on the
    /// principal, or when the job's last turn is
    /// [`ATTENTION_MAX_QUIET_MS`] old; otherwise it is a quiet tick: the
    /// schedule advances and no model is called.
    Attention,
    /// A due fire waits for a quiet stretch: it runs its turn once nobody
    /// has talked to the principal for [`QUIET_STRETCH_MS`], or
    /// [`QUIET_MAX_WAIT_MS`] after it fell due, whichever comes first
    /// (ADR-080 D9). Needs an interval or cron schedule.
    Quiet,
}

impl FireWhen {
    /// The tool / wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Attention => "attention",
            Self::Quiet => "quiet",
        }
    }

    /// Parse the tool / wire form.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "always" => Some(Self::Always),
            "attention" => Some(Self::Attention),
            "quiet" => Some(Self::Quiet),
            _ => None,
        }
    }
}

/// The longest an [`FireWhen::Attention`] job goes without a turn: a due
/// fire this long after the job's last turn runs one even when nothing
/// waits, so habits the principal keeps on its heartbeat still run
/// hourly.
pub const ATTENTION_MAX_QUIET_MS: i64 = 60 * 60 * 1000;

/// The same for the seeded keepalive while it carries the runtime's own
/// text: nothing is kept on it that wants an hourly turn, and rounds look
/// at what changed.
pub const KEEPALIVE_MAX_QUIET_MS: i64 = 24 * 60 * 60 * 1000;

/// How long nobody must have talked to the principal before a due
/// [`FireWhen::Quiet`] fire runs its turn: long enough that a gap in a
/// working day rarely qualifies and a night usually does.
pub const QUIET_STRETCH_MS: i64 = 4 * 60 * 60 * 1000;

/// The longest a due [`FireWhen::Quiet`] fire waits for a quiet
/// stretch. A principal that is never quiet that long still gets its
/// turn, at most this late.
pub const QUIET_MAX_WAIT_MS: i64 = 12 * 60 * 60 * 1000;

/// Why `when` cannot go on a job with `schedule`, if it cannot.
/// `attention` needs a recurring schedule; `quiet` needs an interval or
/// cron schedule (an idle schedule already waits for quiet).
#[must_use]
pub fn when_refusal(when: FireWhen, schedule: &ScheduleKind) -> Option<&'static str> {
    match (when, schedule) {
        (FireWhen::Attention | FireWhen::Quiet, ScheduleKind::At { .. }) => {
            Some("`when` needs a recurring schedule; a one-shot job always runs its turn")
        }
        (FireWhen::Quiet, ScheduleKind::Idle { .. }) => Some(
            "`when: \"quiet\"` needs an interval or cron schedule; an idle schedule already \
             fires once per quiet stretch",
        ),
        _ => None,
    }
}

/// The jobs the runtime seeds for every principal itself: genesis, the
/// keepalive heartbeat (ADR-083), the nightly memory pass (ADR-080) and the
/// round, which looks at what changed.
pub const SEEDED_JOB_IDS: &[&str] = &["genesis", "keepalive", "memory", "round"];

/// Why a run acting for `stamp` may not delete or pause the seeded job
/// `job_id`, if it may not. Only a run the owner started in person (their
/// own message, or a request they approved) stops one; any other run,
/// genesis and scheduled turns included, can retune it in place. A genesis
/// run once deleted the nightly memory job, and nothing noticed
/// (peko-benchmark `docs/RESPONSIBILITY_MASTER_RERUN2_MIMO_2026-10-20.md`).
#[must_use]
pub fn seeded_job_refusal(job_id: &str, stamp: &peko_tools_core::ActingFor) -> Option<String> {
    use peko_tools_core::Origin;
    let by_owner = stamp.is_owner()
        && matches!(
            stamp.origin,
            Origin::Ingress { .. } | Origin::Approval { .. }
        );
    (SEEDED_JOB_IDS.contains(&job_id) && !by_owner).then(|| {
        format!(
            "`{job_id}` is one of the runtime's own jobs; only the owner, in a message of \
             their own, can delete or pause it. Retune it in place with `Cron action=update` \
             (`interval_ms`, `cron`, `when`, `model`) instead."
        )
    })
}

/// The run status a quiet tick leaves on its job. No run row is written.
pub const QUIET_STATUS: &str = "quiet";

/// The run status of a run cut short by a daemon restart. Its outcome is
/// unknown, so it neither resets nor counts toward the retry budget.
pub const INTERRUPTED_STATUS: &str = "interrupted";

/// The run status of a fire that found the job's previous work still in
/// flight (an `Agent` child that outlived its run's timeout). The fire is
/// coalesced with that work, not counted as a failure.
pub const SKIPPED_STATUS: &str = "skipped";

/// The run status of a fire held back by a disruption (ADR-089 D6): the
/// peko's model is unreachable or out of quota, or its own spending limit
/// is reached. It fires once that passes; it neither resets nor counts
/// toward the retry budget.
pub const DEFERRED_STATUS: &str = "deferred";

/// Run status for a fire whose turn the peko's owner stopped (ADR-104
/// D5). It neither resets nor counts toward the retry budget.
pub const STOPPED_STATUS: &str = "stopped";

/// Run status for a fire whose model cannot be used with the present
/// settings: its key is refused or missing, or the model is not set up. It
/// counts toward the retry budget, but past it the job is not switched
/// off, nor is a one-shot deleted: it tries once an hour, and again once
/// the owner changed the key or the model ([`CronJob::waits_for_model`]).
pub const MODEL_UNUSABLE_STATUS: &str = "model_unusable";

/// How a run's status moves the job's consecutive-failure count:
/// `Some(true)` resets it, `Some(false)` bumps it, `None` leaves it.
#[must_use]
pub fn status_resets_failures(status: &str) -> Option<bool> {
    match status {
        "success" => Some(true),
        INTERRUPTED_STATUS | SKIPPED_STATUS | DEFERRED_STATUS | STOPPED_STATUS => None,
        _ => Some(false),
    }
}

impl CronJob {
    /// How many failed runs in a row are the job's limit. A one-shot has
    /// one fire. (Not genesis: boot arms it again from how it ended.)
    #[must_use]
    pub fn retry_budget(&self) -> u32 {
        if self.delete_after_run && self.id != "genesis" {
            return 1;
        }
        self.max_retries.unwrap_or(DEFAULT_MAX_RETRIES)
    }

    /// The model the job itself names; `None` when it runs on its peko's.
    #[must_use]
    pub fn own_model(&self) -> Option<&str> {
        match &self.action {
            CronJobAction::Send { model, .. } => model.as_deref(),
            CronJobAction::SpawnTool {
                tool_name,
                tool_params,
                ..
            } if tool_name == "Agent" => tool_params.get("model")?.as_str(),
            CronJobAction::SpawnTool { .. } => None,
        }
        .filter(|model| !model.trim().is_empty())
    }

    /// Whether the job reached its limit because its model cannot be used
    /// ([`MODEL_UNUSABLE_STATUS`]), and so tries only once an hour. A
    /// paused job waits for nothing.
    #[must_use]
    pub fn waits_for_model(&self) -> bool {
        self.enabled
            && self.last_status.as_deref() == Some(MODEL_UNUSABLE_STATUS)
            && self.consecutive_failures >= self.retry_budget()
    }
}

impl CronJobAction {
    /// Short, human-readable kind label for list rendering.
    #[must_use]
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Send { .. } => "send",
            Self::SpawnTool { .. } => "spawn_tool",
        }
    }
}

/// A scheduled cron job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronJob {
    pub id: String,
    pub name: String,
    /// **Phase B.** The principal this job belongs to, keyed by stable
    /// `PrincipalId` (DID) rather than the legacy `principal_name:
    /// String`. The on-disk filename is still derived from the principal
    /// name (see [`crate::CronScheduler::new`]) so schedule files written
    /// before this rename round-trip through the name; the engine-level
    /// keying and the wire shape carry the DID instead.
    ///
    /// Prelaunch — no compat shim for the legacy `principal: String`
    /// field. Schedule files written before Phase B must be re-created.
    #[serde(rename = "principal_id")]
    pub principal_id: PrincipalId,
    pub schedule: ScheduleKind,
    #[serde(flatten)]
    pub action: CronJobAction,
    pub delete_after_run: bool,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub next_run: DateTime<Utc>,
    pub last_run: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    pub run_count: u32,
    /// Number of consecutive failed runs. Reset to 0 on a successful
    /// run by [`crate::CronScheduler::update_job_after_run`] and
    /// [`crate::CronScheduler::set_job_last_status`]. `#[serde(default)]`
    /// so on-disk v2 records without the field deserialize unchanged.
    #[serde(default)]
    pub consecutive_failures: u32,
    /// How many failed runs in a row pause the job (the engine disables
    /// it via [`crate::CronScheduler::set_job_enabled`]), or slow it down
    /// when its model cannot be used ([`Self::waits_for_model`]). `None`
    /// means [`DEFAULT_MAX_RETRIES`].
    #[serde(default)]
    pub max_retries: Option<u32>,
    /// The session the job was created from (2026-09-08). At fire
    /// time the job runs with THIS session as its caller context —
    /// relative `Agent` paths resolve against it, SpawnTool runs
    /// attribute to it, and `Send` (message) jobs land in it, so a
    /// "remind me" created from `/user-bob` reaches bob's conversation
    /// instead of the trunk. `None` (legacy jobs, trunk-created jobs)
    /// falls back to the trunk session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session: Option<String>,
    /// The stamp of the run that created the job (ADR-078 D5). The job
    /// fires with it and never above it. `None` only on jobs written
    /// before ADR-078; the engine refuses to fire those unless they are
    /// the runtime's own seeded jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<peko_tools_core::ActingFor>,
}

/// Most enabled jobs one non-owner compartment may hold (ADR-078 D5).
pub const NON_OWNER_MAX_JOBS: usize = 5;

/// Shortest interval a non-owner job may repeat at (ADR-078 D5).
pub const NON_OWNER_MIN_INTERVAL: chrono::Duration = chrono::Duration::minutes(15);

/// Whether a run acting for `stamp` may see and manage `job`: owner runs
/// see every job of the principal, every other run only the jobs created
/// from its own compartment.
#[must_use]
pub fn job_visible_to(job: &CronJob, stamp: &peko_tools_core::ActingFor) -> bool {
    stamp.is_owner()
        || job.created_by.as_ref().is_some_and(|creator| {
            creator.compartment == stamp.compartment
                && stamp.compartment != peko_tools_core::Compartment::Detached
        })
}

/// The limits a non-owner run's job must respect (ADR-078 D5): it runs
/// in its creator's own conversation, never on the trunk; it repeats no
/// faster than [`NON_OWNER_MIN_INTERVAL`]; and its compartment holds at
/// most [`NON_OWNER_MAX_JOBS`] enabled jobs, counting `existing`.
pub fn check_non_owner_job(job: &CronJob, existing: &[CronJob]) -> Result<()> {
    let Some(creator) = job.created_by.as_ref() else {
        anyhow::bail!("a cron job needs the stamp of the run that creates it");
    };
    if creator.is_owner() {
        return Ok(());
    }
    if creator.compartment == peko_tools_core::Compartment::Detached {
        anyhow::bail!("an unattributed run cannot schedule cron jobs");
    }
    if job.origin_session.as_deref().is_none_or(str::is_empty) {
        anyhow::bail!(
            "a job created for someone other than the owner runs in that conversation; \
             it cannot target the trunk"
        );
    }
    let too_fast = match &job.schedule {
        ScheduleKind::At { .. } => false,
        ScheduleKind::Every { every_ms } => {
            chrono::Duration::milliseconds(*every_ms as i64) < NON_OWNER_MIN_INTERVAL
        }
        ScheduleKind::Idle { minutes } => {
            i64::try_from(*minutes).is_ok_and(|m| m < NON_OWNER_MIN_INTERVAL.num_minutes())
        }
        ScheduleKind::Cron { .. } => {
            let first = calculate_next_run(&job.schedule, Utc::now())?;
            let second = calculate_next_run(&job.schedule, first)?;
            second - first < NON_OWNER_MIN_INTERVAL
        }
    };
    if too_fast {
        anyhow::bail!(
            "jobs created for someone other than the owner repeat at most every {} minutes",
            NON_OWNER_MIN_INTERVAL.num_minutes()
        );
    }
    let enabled_here = existing
        .iter()
        .filter(|other| other.id != job.id && other.enabled)
        .filter(|other| {
            other
                .created_by
                .as_ref()
                .is_some_and(|c| c.compartment == creator.compartment)
        })
        .count();
    if job.enabled && enabled_here >= NON_OWNER_MAX_JOBS {
        anyhow::bail!(
            "this conversation already has {NON_OWNER_MAX_JOBS} enabled cron jobs; \
             disable or delete one first"
        );
    }
    Ok(())
}

impl CronJob {
    /// A short description for the steer message body. Falls back to
    /// the job's `name` and finally a generic label.
    #[must_use]
    pub fn task_description(&self) -> String {
        match &self.action {
            CronJobAction::Send { message, .. } if !message.is_empty() => message.clone(),
            _ => format!("scheduled job '{}'", self.name),
        }
    }
}

// ─── CronRuntime port trait ────────────────────────────────────────

/// The mutable fields of a job, as one patch. `None` leaves a field as
/// it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobPatch {
    /// Pause or resume the job.
    pub enabled: Option<bool>,
    /// `SpawnTool` jobs only: steer each fire's result back into the
    /// creating session.
    pub wake_on_completion: Option<bool>,
    /// `Send` jobs only: `Some(Some(id))` runs the turn on that
    /// configured model, `Some(None)` returns it to the pinned model.
    pub model: Option<Option<String>>,
    /// `Send` jobs only: when a due fire starts a turn.
    pub when: Option<FireWhen>,
    /// A new recurring schedule. The next fire is computed from it; the
    /// job keeps its id, creator and history.
    pub schedule: Option<ScheduleKind>,
    /// `Send` jobs only: the instruction each fire delivers.
    pub message: Option<String>,
}

impl JobPatch {
    /// Whether the patch changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.wake_on_completion.is_none()
            && self.model.is_none()
            && self.when.is_none()
            && self.schedule.is_none()
            && self.message.is_none()
    }
}

/// Runtime port the cron tools use to talk to the daemon.
///
/// The daemon implements this (see `src/cron/daemon_adapter.rs`).
/// Production deployments inject a real implementation; tests can
/// substitute an in-memory mock. Object-safe so the engine holds
/// `Arc<dyn CronRuntime>`.
#[async_trait]
pub trait CronRuntime: Send + Sync {
    /// Register a new cron job. Returns the assigned job ID.
    async fn add_job(&self, job: CronJob) -> Result<String>;

    /// Delete `principal_id`'s cron job by ID. Returns `Ok(())` whether
    /// the job existed or not (idempotent).
    ///
    /// This and the other by-id methods take the owning principal because
    /// job ids are unique only within one principal's schedule: every
    /// principal has the runtime-seeded `keepalive` and `memory` jobs.
    async fn delete_job(&self, principal_id: &PrincipalId, job_id: &str) -> Result<()>;

    /// List all cron jobs (across all principals — call sites filter
    /// by `principal_name` if needed).
    async fn list_jobs(&self) -> Result<Vec<CronJob>>;

    /// Patch `principal_id`'s job's mutable fields; `None` fields in
    /// `patch` are left untouched. Returns an error when the job does not
    /// exist or the patch does not fit its action.
    async fn update_job(
        &self,
        principal_id: &PrincipalId,
        job_id: &str,
        patch: &JobPatch,
    ) -> Result<()>;

    /// Fire a job immediately, out of schedule. Returns the run id;
    /// coalesces with an in-flight run of the same job (returns the
    /// existing run id instead of double-firing). Manual triggers
    /// ignore the job's `enabled` flag (debugging path). The run
    /// executes in the background; its outcome lands in run history.
    async fn trigger_job(&self, principal_id: &PrincipalId, job_id: &str) -> Result<String>;

    /// Read a job's run history, most recent first, capped at `limit`.
    /// Errors when the job (or its history) does not exist.
    async fn run_history(
        &self,
        principal_id: &PrincipalId,
        job_id: &str,
        limit: usize,
    ) -> Result<Vec<CronRun>>;

    /// `params` in the form `tool` takes, or why a call with them from
    /// where `ctx` is would be refused. With them comes what the job's maker
    /// should know about the tool, if anything.
    async fn check_tool_params(
        &self,
        ctx: &peko_tools_core::ToolContext,
        tool: &str,
        params: serde_json::Value,
    ) -> Result<(serde_json::Value, Option<String>)>;

    /// Whether `principal_id` owns `job_id`'s run history: the job is live
    /// in that principal's schedule, or it was deleted (a fired one-shot
    /// job reaps itself) and its runs remain there. Live-job listings
    /// cannot answer this for reaped jobs.
    async fn owns_job_history(&self, principal_id: &PrincipalId, job_id: &str) -> Result<bool>;
}

// ─── Public helpers used by the cron tools ────────────────────────

/// Turn a 5-field crontab expression (`min hour day month weekday`) into
/// the 7 fields the `cron` crate reads (`sec min hour day month weekday
/// year`).
///
/// Crontab numbers weekdays 0-7 with 0 and 7 both Sunday; the crate
/// numbers them 1-7 from Sunday, so a numeric weekday is renumbered.
/// Expressions with 6 or 7 fields are the crate's own form and are left
/// unchanged.
pub fn normalize_cron_expr(expr: &str) -> String {
    let trimmed = expr.trim();
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    match parts.as_slice() {
        [minute, hour, day, month, weekday] => {
            let weekday: Vec<String> = weekday
                .split(',')
                .map(|item| renumber_weekdays(item).unwrap_or_else(|| item.to_string()))
                .collect();
            format!("0 {minute} {hour} {day} {month} {} *", weekday.join(","))
        }
        _ => trimmed.to_string(),
    }
}

/// One item of a crontab weekday list (`1`, `1-5`, `1-5/2`, `1/2`) in the
/// `cron` crate's numbering. `None` for anything else: `*` and names mean
/// the same there, and a number that is no weekday is refused there.
fn renumber_weekdays(item: &str) -> Option<String> {
    let number = |text: &str| -> Option<u32> {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
            .filter(|n| *n <= 7)
    };
    let (days, step) = match item.split_once('/') {
        Some((days, step)) => (days, Some(number(step).filter(|step| *step > 0)?)),
        None => (item, None),
    };
    let (first, last) = match days.split_once('-') {
        Some((first, last)) => (number(first)?, number(last)?),
        None => {
            let day = number(days)?;
            (day, if step.is_some() { day.max(6) } else { day })
        }
    };
    if first > last {
        return None;
    }
    let days: Vec<String> = (first..=last)
        .step_by(step.unwrap_or(1) as usize)
        .map(|day| (day % 7 + 1).to_string())
        .collect();
    Some(days.join(","))
}

/// The fields that each set a schedule; a job has exactly one.
const SCHEDULE_FIELDS: [&str; 5] = ["delay", "at", "interval_ms", "cron", "idle_ms"];

/// The schedule in the parameters of `Cron` `create` or `update`.
pub fn resolve_schedule_kind(params: &serde_json::Value) -> Result<ScheduleKind> {
    use std::str::FromStr;

    let given: Vec<String> = SCHEDULE_FIELDS
        .iter()
        .filter(|field| params.get(**field).is_some_and(|v| !v.is_null()))
        .map(|field| format!("`{field}`"))
        .collect();
    if given.len() > 1 {
        anyhow::bail!("give one schedule: {} were given", given.join(" and "));
    }
    let timezone = params.get("timezone").and_then(|v| v.as_str());
    if let (Some(_), [field]) = (timezone, given.as_slice()) {
        if !matches!(field.as_str(), "`at`" | "`cron`") {
            anyhow::bail!("`timezone` applies to `at` and `cron`: leave it out with {field}");
        }
    }

    // Resolved to a time now, so the caller does no clock arithmetic.
    if let Some(delay) = params.get("delay").and_then(|v| v.as_str()) {
        let invalid = || {
            anyhow::anyhow!(
                "Invalid duration '{delay}': `delay` takes a number and a unit, e.g. 90s, 5m, \
                 1h, 1d"
            )
        };
        if !delay.trim().ends_with(['s', 'm', 'h', 'd', 'w']) {
            anyhow::bail!("`delay` '{delay}' needs a unit: 60s, 5m, 1h or 1d");
        }
        let ms = parse_duration_ms(delay).map_err(|_| invalid())?;
        if ms == 0 {
            anyhow::bail!("`delay` must be a positive duration (e.g. \"90s\", \"5m\")");
        }
        let at = time_after(Utc::now(), ms).map_err(|_| invalid())?;
        return Ok(ScheduleKind::At {
            at: at.with_timezone(&machine_zone()).to_rfc3339(),
        });
    }

    if let Some(at) = params.get("at").and_then(|v| v.as_str()) {
        return Ok(ScheduleKind::At {
            at: resolve_at(at, timezone)?,
        });
    }

    // 'interval_ms'
    if let Some(interval_ms) = params.get("interval_ms").and_then(|v| v.as_u64()) {
        return Ok(ScheduleKind::Every {
            every_ms: interval_ms,
        });
    }

    // 'cron' expression
    if let Some(expr) = params.get("cron").and_then(|v| v.as_str()) {
        let normalized = normalize_cron_expr(expr);
        cron::Schedule::from_str(&normalized).map_err(|_| {
            anyhow::anyhow!(
                "Invalid cron expression '{expr}': use 5 fields, minute hour day month weekday, \
                 e.g. `0 9 * * mon-fri`"
            )
        })?;
        let tz = match timezone {
            Some(tz) => {
                parse_timezone(tz)?;
                Some(tz.to_string())
            }
            // "Every day at 9" means 9 where the user is: default to the
            // machine's zone, recorded on the job so it stays fixed.
            None => local_timezone(),
        };
        return Ok(ScheduleKind::Cron {
            expr: expr.to_string(),
            tz,
        });
    }

    // 'idle_ms'
    if let Some(idle_ms) = params.get("idle_ms").and_then(|v| v.as_u64()) {
        let minutes = idle_ms / 60000;
        return Ok(ScheduleKind::Idle {
            minutes: minutes.max(1),
        });
    }

    Err(anyhow::anyhow!(
        "No schedule provided. Supply one of: delay, at, interval_ms, cron, idle_ms."
    ))
}

pub(crate) fn parse_timezone(tz: &str) -> Result<chrono_tz::Tz> {
    tz.parse()
        .map_err(|e| anyhow::anyhow!("Invalid timezone '{tz}': {e}"))
}

/// The RFC 3339 time for a one-shot's `at`. A time without an offset is
/// read in `timezone`, or in this machine's.
fn resolve_at(text: &str, timezone: Option<&str>) -> Result<String> {
    let now = Utc::now();
    let zone = match timezone {
        Some(tz) => parse_timezone(tz)?,
        None => machine_zone(),
    };
    let at = parse_when(text, now, &zone, When::Ahead).map_err(|e| anyhow::anyhow!("`at`: {e}"))?;
    // Only a time without an offset depends on the zone it is read in.
    let hour_east = chrono::FixedOffset::east_opt(3600).expect("one hour is an offset");
    let fixed = parse_when(text, now, &Utc, When::Ahead)?
        == parse_when(text, now, &hour_east, When::Ahead)?;
    let local = at.with_timezone(&zone);
    if fixed && timezone.is_some() {
        anyhow::bail!("`at` '{text}' already names one moment: leave out `timezone`");
    }
    if !fixed && zone.from_local_datetime(&local.naive_local()).latest() != Some(local) {
        anyhow::bail!("`at` '{text}' happens twice, as clocks go back: add the offset you mean");
    }
    Ok(local.to_rfc3339())
}

/// The machine's IANA timezone, when it is known and `chrono-tz` can
/// resolve it; `None` falls back to UTC.
fn local_timezone() -> Option<String> {
    iana_time_zone::get_timezone()
        .ok()
        .filter(|tz| tz.parse::<chrono_tz::Tz>().is_ok())
}

/// The machine's timezone, or UTC when it is not known.
fn machine_zone() -> chrono_tz::Tz {
    local_timezone()
        .and_then(|tz| tz.parse().ok())
        .unwrap_or(chrono_tz::UTC)
}

/// Parse a human duration into milliseconds. Accepts a bare number
/// (milliseconds, matching `interval_ms`) or a number with a single
/// `s`/`m`/`h`/`d` suffix ("30s", "5m", "1h", "1d"). Hand-rolled to
/// avoid a new dependency — the workspace has no humantime-style crate.
/// Shared by the CLI (`--interval`, `--at "in 10m"`) and the
/// `Cron action create` tool's `delay` arg.
pub fn parse_duration_ms(input: &str) -> Result<u64> {
    let input = input.trim();
    let (digits, mult) = match input.chars().last() {
        Some('s') => (&input[..input.len() - 1], 1_000u64),
        Some('m') => (&input[..input.len() - 1], 60_000),
        Some('h') => (&input[..input.len() - 1], 3_600_000),
        Some('d') => (&input[..input.len() - 1], 86_400_000),
        Some('w') => (&input[..input.len() - 1], 604_800_000),
        _ => (input, 1),
    };
    let value: u64 = digits.trim().parse().map_err(|_| invalid_duration(input))?;
    value
        .checked_mul(mult)
        .ok_or_else(|| invalid_duration(input))
}

pub(crate) fn invalid_duration(input: &str) -> anyhow::Error {
    anyhow::anyhow!("Invalid duration '{input}' (use e.g. 60000, 30s, 5m, 1h, 1d)")
}

/// How [`parse_when`] reads a length of time and a date without a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// A length counts forward from now; a date is its first moment.
    Ahead,
    /// A length counts back from now; a date is its first moment.
    Since,
    /// A length counts back from now; a date is its last moment.
    Until,
}

/// A time as a model writes one: RFC 3339 with or without seconds, a
/// date with or without a time and no offset (read in `zone`), or a length
/// of time from now with its unit (`90m`, `2d`, `1w`).
pub fn parse_when<Z: TimeZone>(
    text: &str,
    now: DateTime<Utc>,
    zone: &Z,
    when: When,
) -> Result<DateTime<Utc>> {
    let text = text.trim();
    let invalid = || {
        anyhow::anyhow!(
            "'{text}' is not a time: use a date (2026-01-31), a date and time \
             (2026-01-31T09:00, with an offset such as Z or +01:00 or in local time), \
             or a length with its unit (90m, 2h, 2d, 1w)"
        )
    };
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Ok(at.with_timezone(&Utc));
    }
    // RFC 3339 wants seconds; people and models leave them out.
    let offset = text.strip_suffix(['Z', 'z']).map(|t| format!("{t}+00:00"));
    let offset = offset.as_deref().unwrap_or(text);
    for format in [
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%d %H:%M%:z",
        "%Y-%m-%d %H:%M:%S%:z",
    ] {
        if let Ok(at) = DateTime::parse_from_str(offset, format) {
            return Ok(at.with_timezone(&Utc));
        }
    }
    let local = |at: NaiveDateTime| {
        zone.from_local_datetime(&at)
            .earliest()
            .map(|at| at.with_timezone(&Utc))
            .ok_or_else(|| anyhow::anyhow!("'{text}' does not exist: clocks skip that hour"))
    };
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(at) = NaiveDateTime::parse_from_str(text, format) {
            return local(at);
        }
    }
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        if when == When::Until {
            let next = day.succ_opt().ok_or_else(invalid)?;
            return Ok(
                day_start(next, zone).ok_or_else(invalid)? - chrono::Duration::milliseconds(1)
            );
        }
        return day_start(day, zone).ok_or_else(invalid);
    }
    if !text.ends_with(['s', 'm', 'h', 'd', 'w']) {
        return Err(invalid());
    }
    let ms = parse_duration_ms(text).map_err(|_| invalid())?;
    match when {
        When::Ahead => time_after(now, ms).map_err(|_| invalid()),
        When::Since | When::Until => i64::try_from(ms)
            .ok()
            .and_then(chrono::Duration::try_milliseconds)
            .and_then(|length| now.checked_sub_signed(length))
            .ok_or_else(invalid),
    }
}

/// The first moment of `day` in `zone`. Where clocks skip midnight, that is
/// the first hour there is.
fn day_start<Z: TimeZone>(day: NaiveDate, zone: &Z) -> Option<DateTime<Utc>> {
    (0..3)
        .filter_map(|hour| day.and_hms_opt(hour, 0, 0))
        .find_map(|at| zone.from_local_datetime(&at).earliest())
        .map(|at| at.with_timezone(&Utc))
}

/// The time `ms` milliseconds after `from`; an error past the last date a
/// time can hold.
pub fn time_after(from: DateTime<Utc>, ms: u64) -> Result<DateTime<Utc>> {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::Duration::try_milliseconds)
        .and_then(|length| from.checked_add_signed(length))
        .ok_or_else(|| anyhow::anyhow!("{ms} ms is too long"))
}

/// Where a schedule with no time left to fire is parked: too far off for
/// `due_jobs` to pick it up.
pub fn never_after(after: DateTime<Utc>) -> DateTime<Utc> {
    after + chrono::Duration::days(365 * 100)
}

/// When a job next fires, in its schedule's zone or this machine's; null
/// when no time is set (an idle job waits for quiet).
fn render_next_run(schedule: &ScheduleKind, next_run: DateTime<Utc>) -> serde_json::Value {
    if matches!(schedule, ScheduleKind::Idle { .. })
        || next_run > Utc::now() + chrono::Duration::days(365 * 99)
    {
        return serde_json::Value::Null;
    }
    render_time(schedule, next_run).into()
}

/// `time` in the schedule's zone, or this machine's.
fn render_time(schedule: &ScheduleKind, time: DateTime<Utc>) -> String {
    let secs = chrono::SecondsFormat::Secs;
    let zone = match schedule {
        // A one-shot keeps its zone as the offset of its time.
        ScheduleKind::At { at } => {
            if let Ok(at) = DateTime::parse_from_rfc3339(at) {
                return time.with_timezone(at.offset()).to_rfc3339_opts(secs, true);
            }
            machine_zone()
        }
        ScheduleKind::Cron { tz, .. } => tz
            .as_deref()
            .and_then(|tz| tz.parse().ok())
            .unwrap_or(chrono_tz::UTC),
        _ => machine_zone(),
    };
    time.with_timezone(&zone).to_rfc3339_opts(secs, true)
}

/// A schedule in the fields `create` takes.
fn render_schedule(schedule: &ScheduleKind) -> serde_json::Value {
    match schedule {
        ScheduleKind::At { at } => serde_json::json!({"at": at}),
        ScheduleKind::Every { every_ms } => serde_json::json!({"interval_ms": every_ms}),
        ScheduleKind::Cron { expr, tz } => serde_json::json!({
            "cron": expr,
            "timezone": tz.as_deref().unwrap_or("UTC"),
        }),
        ScheduleKind::Idle { minutes } => {
            serde_json::json!({"idle_ms": minutes.saturating_mul(60_000)})
        }
    }
}

/// Refuse a cron expression with no occurrence after `now`, such as one
/// whose year has passed.
pub(crate) fn validate_cron_occurs(schedule: &ScheduleKind, now: DateTime<Utc>) -> Result<()> {
    if let ScheduleKind::Cron { expr, .. } = schedule {
        if calculate_next_run(schedule, now)? == never_after(now) {
            anyhow::bail!("cron expression '{expr}' has no time left to run");
        }
    }
    Ok(())
}

/// Calculate the next run time for a schedule kind (pure function, no
/// storage access).
///
/// - `At { at }` parses the RFC3339 timestamp. If the parsed time is
///   in the past relative to `after` (i.e. the job has already fired),
///   returns the far-future sentinel so the job does not re-fire.
///   Otherwise returns the parsed time unchanged.
/// - `Every { every_ms }` adds the interval to `after`.
/// - `Cron { expr, tz }` uses the `cron` crate's next-occurrence logic,
///   with optional timezone resolution via `chrono-tz`. An expression
///   with no occurrence left returns the far-future sentinel.
/// - `Idle` returns a sentinel far-future timestamp (100 years) so it
///   doesn't get picked up by `due_jobs`.
pub fn calculate_next_run(schedule: &ScheduleKind, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
    use std::str::FromStr;

    match schedule {
        ScheduleKind::At { at } => {
            let dt = DateTime::parse_from_rfc3339(at)
                .map_err(|e| anyhow::anyhow!("Invalid timestamp: {e}"))?;
            let dt_utc = dt.with_timezone(&Utc);
            // One-shot: if the at time has already passed, return the
            // far-future sentinel so the job does not re-fire on every
            // poll tick. Matches the Idle sentinel pattern.
            if dt_utc <= after {
                Ok(never_after(after))
            } else {
                Ok(dt_utc)
            }
        }
        ScheduleKind::Every { every_ms } => time_after(after, *every_ms),
        ScheduleKind::Cron { expr, tz } => {
            let normalized = normalize_cron_expr(expr);
            let schedule = cron::Schedule::from_str(&normalized)
                .map_err(|e| anyhow::anyhow!("Invalid cron expression: {e}"))?;

            if let Some(tz_str) = tz {
                let tz: chrono_tz::Tz = tz_str
                    .parse()
                    .map_err(|e| anyhow::anyhow!("Invalid timezone: {e}"))?;
                let local_after = after.with_timezone(&tz);
                Ok(schedule
                    .after(&local_after)
                    .next()
                    .map_or_else(|| never_after(after), |next| next.with_timezone(&Utc)))
            } else {
                Ok(schedule
                    .after(&after)
                    .next()
                    .unwrap_or_else(|| never_after(after)))
            }
        }
        ScheduleKind::Idle { .. } => Ok(never_after(after)),
    }
}

/// Compute the next fire time for an `Every` interval job, anchored to
/// its *scheduled* time rather than the actual finish time.
///
/// `calculate_next_run(Every)` returns `after + every_ms`; when the
/// caller passes the actual finish time (which the cron engine did), the
/// tick quantisation slip (up to one poll interval, 15s by default) plus
/// the execution time accumulate into permanent drift — a 60s job fired
/// every ~75s (2026-08-07 field test, Finding 6). Anchoring to the
/// scheduled `next_run` preserves the grid. Slots at or before `now` are
/// skipped without bursting; the engine pairs this with
/// [`interval_catch_up_slot`] so a successful run that overran still
/// fires once more.
pub fn calculate_next_interval_anchored(
    scheduled: DateTime<Utc>,
    every_ms: u64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    if every_ms == 0 {
        return now;
    }
    let step = chrono::Duration::milliseconds(every_ms as i64);
    let mut next = scheduled + step;
    while next <= now {
        next += step;
    }
    next
}

/// When a job whose model cannot be used tries again: on its own
/// schedule, and no sooner than an hour after the fire that `started` and
/// `finished` then. `regular` is when the schedule alone would fire it,
/// which stands for a schedule that has no time (`Idle`, see
/// [`idle_try_is_too_soon`]). A one-shot has no later time of its own, so
/// it tries at the hour; fired by hand before it was due, it keeps its
/// time.
pub fn next_hourly_try(
    job: &CronJob,
    regular: DateTime<Utc>,
    started: DateTime<Utc>,
    finished: DateTime<Utc>,
) -> Result<DateTime<Utc>> {
    let floor = (started + MODEL_RETRY_GAP).max(finished);
    match &job.schedule {
        ScheduleKind::At { .. } if job.next_run > finished => Ok(job.next_run),
        ScheduleKind::At { .. } => Ok(floor),
        ScheduleKind::Every { every_ms } => Ok(calculate_next_interval_anchored(
            job.next_run,
            *every_ms,
            floor,
        )),
        ScheduleKind::Cron { .. } => calculate_next_run(&job.schedule, floor),
        ScheduleKind::Idle { .. } => Ok(regular),
    }
}

/// Whether an `Idle` job that [waits for a model](CronJob::waits_for_model)
/// tried less than an hour ago. Its fires come from the idle check, not
/// from `next_run`.
#[must_use]
pub fn idle_try_is_too_soon(job: &CronJob, now: DateTime<Utc>) -> bool {
    job.waits_for_model()
        && job
            .last_run
            .is_some_and(|last| now < last + MODEL_RETRY_GAP)
}

/// The hour between tries while a model cannot be used, less a minute: a
/// fire starts a few seconds after its slot, and an hourly job must not
/// lose every other one to that.
const MODEL_RETRY_GAP: chrono::Duration = chrono::Duration::minutes(59);

/// The slot a successful `Every` run that overran fires once more at:
/// the latest grid slot after `scheduled` and at or before `finished`.
/// `None` when the run finished before its next slot.
///
/// The slot is already due, so the job runs again on the next poll, and
/// completion anchors to it, which keeps the grid. However many slots the
/// run spanned, it catches up once: a turn ending 5 s past a 60 s slot
/// used to lose that whole interval and the check it was due to make
/// (peko-benchmark `docs/RESPONSIBILITY_MASTER_RERUN_MIMO_2026-10-19.md`).
pub fn interval_catch_up_slot(
    scheduled: DateTime<Utc>,
    every_ms: u64,
    finished: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if every_ms == 0 {
        return None;
    }
    let step = chrono::Duration::milliseconds(every_ms as i64);
    let missed = calculate_next_interval_anchored(scheduled, every_ms, finished) - step;
    (missed > scheduled).then_some(missed)
}

/// What `Cron` `list` returns for `jobs`.
pub fn render_job_list(jobs: Vec<CronJob>) -> serde_json::Value {
    let jobs_json: Vec<_> = jobs
        .into_iter()
        .map(|j| {
            let failures = j.consecutive_failures;
            let model_unusable = j.last_status.as_deref() == Some(MODEL_UNUSABLE_STATUS);
            let status = if j.waits_for_model() {
                "active, but tries only once an hour: its model cannot be used (the key is \
                 refused or missing, or the model is not set up); it goes on by itself once \
                 your owner fixes that"
                    .to_string()
            } else if j.enabled {
                "active".to_string()
            } else if !model_unusable && failures >= j.retry_budget().max(1) {
                format!("disabled after {failures} failed runs in a row")
            } else {
                "disabled".to_string()
            };
            let mut obj = serde_json::json!({
                "id": j.id,
                "label": j.name,
                "schedule": render_schedule(&j.schedule),
                "status": status,
                "next_run_at": render_next_run(&j.schedule, j.next_run),
                "run_count": j.run_count,
            });
            let map = obj.as_object_mut().expect("object literal above");
            if let Some(at) = j.last_run {
                map.insert("last_run_at".into(), render_time(&j.schedule, at).into());
            }
            if let Some(status) = &j.last_status {
                map.insert("last_status".into(), status.clone().into());
            }
            if failures > 0 {
                map.insert("consecutive_failures".into(), failures.into());
            }
            match &j.action {
                CronJobAction::Send {
                    message,
                    target,
                    model,
                    when,
                } => {
                    map.insert(
                        "message".to_string(),
                        serde_json::Value::String(message.clone()),
                    );
                    if let Some(t) = target {
                        map.insert("target".to_string(), serde_json::Value::String(t.clone()));
                    }
                    if let Some(m) = model {
                        map.insert("model".to_string(), serde_json::Value::String(m.clone()));
                    }
                    if let Some(w) = when {
                        map.insert("when".to_string(), w.as_str().into());
                    }
                }
                CronJobAction::SpawnTool {
                    tool_name,
                    tool_params,
                    wake_on_completion,
                    timeout_secs,
                } => {
                    map.insert(
                        "tool".to_string(),
                        serde_json::Value::String(tool_name.clone()),
                    );
                    map.insert("params".to_string(), tool_params.clone());
                    if let Some(w) = wake_on_completion {
                        map.insert(
                            "wake_on_completion".to_string(),
                            serde_json::Value::Bool(*w),
                        );
                    }
                    if let Some(t) = timeout_secs {
                        map.insert(
                            "timeout_secs".to_string(),
                            serde_json::Value::Number((*t).into()),
                        );
                    }
                }
            }
            obj
        })
        .collect();

    serde_json::json!({
        "jobs": jobs_json,
        "count": jobs_json.len(),
    })
}

// ─── Private action handlers ────────────────────────────

// One text per field that several actions take: the model sees one.
const ID_TEXT: &str = "The job's id, or its label";
const LABEL_TEXT: &str =
    "create: the job's name, which stays. Other actions: names the job, instead of `id`";
const MESSAGE_TEXT: &str = "Message jobs only: the instruction each fire delivers";
const MODEL_TEXT: &str = "Message jobs only: configured model id each fire's turn runs on (see ModelList); update: '' returns to your pinned model";
const WHEN_TEXT: &str = "Recurring message jobs only. \"attention\": a fire runs its turn only when something waits on you (posts, unread activity, ready plan steps, a failed job) or the job's last turn is an hour old; other fires call no model. \"quiet\" (interval or cron): a due fire waits until nobody has talked to you for 4 hours, at most 12 hours past due. \"always\" (default): every fire runs.";
const WAKE_TEXT: &str =
    "Tool jobs only: send each fire's result to the conversation that made the job (default false)";
const INTERVAL_TEXT: &str = "Recurring interval in ms (message jobs: at least 60000)";
const CRON_TEXT: &str =
    "minute hour day month weekday; weekday 0-7, 0 and 7 are Sunday, or names (mon-fri)";
const TIMEZONE_TEXT: &str =
    "IANA zone for `cron` and `at`, e.g. 'Europe/Berlin' (default: this machine's)";
const IDLE_TEXT: &str =
    "Fire once per quiet stretch: after nobody has talked to you this long, in ms (whole minutes)";

mod create;
mod delete;
mod history;
mod list;
mod trigger;
mod update;

pub(crate) use create::CronCreateAction;
pub(crate) use delete::CronDeleteAction;
pub(crate) use history::CronHistoryAction;
pub(crate) use list::CronListAction;
pub(crate) use trigger::CronTriggerAction;
pub(crate) use update::CronUpdateAction;

/// Register a job via the runtime port. Returns the standard
/// `{"id", "label", "status", "next_run_at"}` JSON shape.
pub async fn add_job_via_runtime(
    runtime: &Arc<dyn CronRuntime>,
    job: CronJob,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let next_run = render_next_run(&job.schedule, job.next_run);
    let label = job.name.clone();
    let returned_id = runtime.add_job(job).await?;
    Ok(json!({
        "id": returned_id,
        "label": label,
        "status": "registered",
        "next_run_at": next_run,
    }))
}

// ─── Global runtime registration ──────────────────────────────────

/// Cron runtime slot, installed once by the daemon. Cron actions resolve it
/// at execution time, so the stable catalog can be installed before startup
/// completes. A call before installation reports that cron is unavailable.
static RUNTIME: OnceLock<Arc<dyn CronRuntime>> = OnceLock::new();

/// Install the cron runtime. Subsequent registrations leave it unchanged.
pub fn set_global_runtime(runtime: Arc<dyn CronRuntime>) {
    if RUNTIME.set(runtime).is_err() {
        // Idempotent: if the same runtime is set twice, that's a
        // misconfiguration but not catastrophic. Silently no-op
        // rather than panicking in test harnesses that re-init.
    }
}

/// Read the cron runtime, or `None` before daemon installation.
pub fn global_runtime() -> Option<Arc<dyn CronRuntime>> {
    RUNTIME.get().cloned()
}

/// The runtime a [`CronTool`] dispatches to: an explicitly bound runtime,
/// or the daemon-installed slot when unbound. Explicit binding lets tests
/// (and future composition roots) drive the tool without process-global
/// state, which can only be installed once per process.
#[derive(Clone, Default)]
pub(crate) struct RuntimeBinding(Option<Arc<dyn CronRuntime>>);

impl RuntimeBinding {
    pub(crate) fn resolve(&self) -> Option<Arc<dyn CronRuntime>> {
        self.0.clone().or_else(global_runtime)
    }
}

#[cfg(test)]
mod tests {
    //! Pin the JSON wire shape against the daemon-side mirror.
    //!
    //! Root's `src/cron/mod.rs` re-exports the same four DTOs from
    //! this module, so deserializing a value through both paths and
    //! asserting equality proves the wire shapes still match.
    use super::*;

    #[test]
    fn times_are_read_as_models_write_them() {
        let now = "2026-10-20T12:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let tokyo = chrono_tz::Asia::Tokyo;
        let read = |text: &str, when| {
            parse_when(text, now, &tokyo, when)
                .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        };
        for (text, at) in [
            ("2026-10-18T01:50:00Z", "2026-10-18T01:50:00Z"),
            ("2026-10-18T01:50Z", "2026-10-18T01:50:00Z"),
            ("2026-10-18T01:50+02:00", "2026-10-17T23:50:00Z"),
            ("2026-10-18 01:50", "2026-10-17T16:50:00Z"),
            ("2026-10-18T01:50:30", "2026-10-17T16:50:30Z"),
            ("2026-10-26", "2026-10-25T15:00:00Z"),
            ("90m", "2026-10-20T13:30:00Z"),
            ("1w", "2026-10-27T12:00:00Z"),
        ] {
            assert_eq!(read(text, When::Ahead).unwrap(), at, "{text}");
        }
        assert_eq!(read("2d", When::Since).unwrap(), "2026-10-18T12:00:00Z");
        assert_eq!(
            read("2026-10-26", When::Until).unwrap(),
            "2026-10-26T14:59:59Z"
        );
        for bad in [
            "",
            "60",
            "soon",
            "2026-13-01",
            "-5m",
            "99999999999999w",
            "д",
        ] {
            let error = read(bad, When::Ahead).unwrap_err().to_string();
            assert!(error.contains("is not a time"), "{bad:?}: {error}");
        }
    }

    /// Where clocks skip midnight, the day starts at the first hour there is.
    #[test]
    fn a_day_without_midnight_has_a_start() {
        let at = parse_when(
            "2026-09-06",
            Utc::now(),
            &chrono_tz::America::Santiago,
            When::Ahead,
        )
        .unwrap();
        assert_eq!(at.to_rfc3339(), "2026-09-06T04:00:00+00:00");
    }

    #[test]
    fn deferred_neither_resets_nor_counts_failures() {
        assert_eq!(super::status_resets_failures(super::DEFERRED_STATUS), None);
        assert_eq!(super::status_resets_failures("failed"), Some(false));
    }

    fn stamped_job(id: &str, trust: peko_tools_core::Trust, every_ms: u64) -> CronJob {
        CronJob {
            id: id.into(),
            name: id.into(),
            principal_id: PrincipalId("prin_x".into()),
            schedule: ScheduleKind::Every { every_ms },
            action: CronJobAction::Send {
                message: "ping".into(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now(),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: Some("guest-session".into()),
            created_by: Some(peko_tools_core::ActingFor {
                origin_actor: None,
                actor: "user:hub:x".into(),
                name: None,
                trust,
                compartment: peko_tools_core::Compartment::Conversation {
                    channel: "dm_x".into(),
                },
                origin: peko_tools_core::Origin::Ingress { channel: None },
                owner_request: false,
            }),
        }
    }

    /// ADR-078 D5: a non-owner job stays in its conversation, repeats no
    /// faster than the floor, and its conversation holds a few at most.
    #[test]
    fn non_owner_jobs_are_bounded() {
        use peko_tools_core::Trust;
        let ok = stamped_job("ok", Trust::Untrusted, 3_600_000);
        assert!(check_non_owner_job(&ok, &[]).is_ok());

        let mut trunk = ok.clone();
        trunk.origin_session = None;
        assert!(check_non_owner_job(&trunk, &[]).is_err(), "no trunk target");

        let fast = stamped_job("fast", Trust::Untrusted, 60_000);
        assert!(check_non_owner_job(&fast, &[]).is_err(), "too frequent");

        let existing: Vec<_> = (0..NON_OWNER_MAX_JOBS)
            .map(|i| stamped_job(&format!("j{i}"), Trust::Untrusted, 3_600_000))
            .collect();
        assert!(check_non_owner_job(&ok, &existing).is_err(), "cap reached");

        let mut unattributed = ok.clone();
        unattributed.created_by = Some(peko_tools_core::ActingFor::unattributed());
        assert!(check_non_owner_job(&unattributed, &[]).is_err());

        let mut owner = stamped_job("owner", Trust::Owner, 60_000);
        owner.origin_session = None;
        assert!(
            check_non_owner_job(&owner, &existing).is_ok(),
            "the owner is unbounded"
        );
    }

    #[test]
    fn non_owner_runs_see_only_their_conversations_jobs() {
        use peko_tools_core::{ActingFor, Trust};
        let job = stamped_job("j", Trust::Untrusted, 3_600_000);
        let same = job.created_by.clone().unwrap();
        let mut other = same.clone();
        other.compartment = peko_tools_core::Compartment::Conversation {
            channel: "dm_y".into(),
        };
        assert!(job_visible_to(&job, &same));
        assert!(!job_visible_to(&job, &other));
        assert!(job_visible_to(&job, &ActingFor::runtime()));
        assert!(!job_visible_to(&job, &ActingFor::unattributed()));
        let mut legacy = job.clone();
        legacy.created_by = None;
        assert!(!job_visible_to(&legacy, &same));
        let _ = Trust::Owner;
    }

    #[test]
    fn anchored_interval_keeps_schedule_period() {
        // Scheduled 10:00:00, every 60s, run finished 15s late (tick
        // quantisation) — the next slot must be 10:01:00, not 10:01:15.
        let scheduled = DateTime::parse_from_rfc3339("2026-08-07T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = DateTime::parse_from_rfc3339("2026-08-07T10:00:15Z")
            .unwrap()
            .with_timezone(&Utc);
        let next = calculate_next_interval_anchored(scheduled, 60_000, now);
        assert_eq!(
            next,
            DateTime::parse_from_rfc3339("2026-08-07T10:01:00Z")
                .unwrap()
                .with_timezone(&Utc)
        );
    }

    #[test]
    fn anchored_interval_skips_missed_slots_without_bursting() {
        // Daemon was down (or the run took) 3.5 periods — the next slot
        // is the first future multiple of the anchor, not a burst of
        // catch-up fires and not now+interval.
        let scheduled = DateTime::parse_from_rfc3339("2026-08-07T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = DateTime::parse_from_rfc3339("2026-08-07T10:03:30Z")
            .unwrap()
            .with_timezone(&Utc);
        let next = calculate_next_interval_anchored(scheduled, 60_000, now);
        assert_eq!(
            next,
            DateTime::parse_from_rfc3339("2026-08-07T10:04:00Z")
                .unwrap()
                .with_timezone(&Utc)
        );
    }

    #[test]
    fn anchored_interval_boundary_and_worker_overrun() {
        let scheduled = DateTime::parse_from_rfc3339("2026-10-07T05:25:56Z")
            .unwrap()
            .with_timezone(&Utc);
        // Finishing on the next slot counts as overdue: the next future
        // slot is one step later. A successful run catches up on the
        // overdue slot separately (`interval_catch_up_slot`).
        for (finish_ms, next_ms) in [(59_999, 60_000), (60_000, 120_000), (60_759, 120_000)] {
            assert_eq!(
                calculate_next_interval_anchored(
                    scheduled,
                    60_000,
                    scheduled + chrono::Duration::milliseconds(finish_ms),
                ),
                scheduled + chrono::Duration::milliseconds(next_ms)
            );
        }
    }

    #[test]
    fn overrun_catches_up_once_at_the_latest_missed_slot() {
        let scheduled = DateTime::parse_from_rfc3339("2026-10-19T05:57:56Z")
            .unwrap()
            .with_timezone(&Utc);
        let at = |ms: i64| scheduled + chrono::Duration::milliseconds(ms);
        // Before the next slot: nothing to catch up. On or past it: the
        // latest slot at or before completion, never more than one.
        for (finish_ms, slot_ms) in [
            (-10_000, None),
            (59_999, None),
            (60_000, Some(60_000)),
            (64_900, Some(60_000)),
            (210_000, Some(180_000)),
        ] {
            assert_eq!(
                interval_catch_up_slot(scheduled, 60_000, at(finish_ms)),
                slot_ms.map(at),
                "finished at +{finish_ms} ms"
            );
        }
        assert_eq!(interval_catch_up_slot(scheduled, 0, at(60_000)), None);
    }

    #[test]
    fn anchored_interval_zero_ms_does_not_hang() {
        let now = Utc::now();
        assert_eq!(calculate_next_interval_anchored(now, 0, now), now);
    }

    #[test]
    fn schedule_kind_roundtrip() {
        let cases = vec![
            ScheduleKind::At {
                at: "2026-07-21T10:00:00Z".into(),
            },
            ScheduleKind::Every { every_ms: 60_000 },
            ScheduleKind::Cron {
                expr: "0 * * * *".into(),
                tz: Some("UTC".into()),
            },
            ScheduleKind::Idle { minutes: 5 },
        ];
        for s in cases {
            let json = serde_json::to_string(&s).unwrap();
            let back: ScheduleKind = serde_json::from_str(&json).unwrap();
            assert_eq!(format!("{:?}", s), format!("{:?}", back));
        }
    }

    /// How `list` shows each schedule to the model, including the unit
    /// boundaries of an interval.
    #[test]
    fn schedules_display_in_their_natural_unit() {
        for (every_ms, shown) in [
            (30_000, "every 30s"),
            (59_999, "every 59s"),
            (60_000, "every 1m"),
            (3_599_999, "every 59m"),
            (3_600_000, "every 1h"),
            (7_200_000, "every 2h"),
        ] {
            assert_eq!(ScheduleKind::Every { every_ms }.display(), shown);
        }
        let at = ScheduleKind::At {
            at: "2026-10-10T09:00:00Z".into(),
        };
        assert_eq!(at.display(), "at 2026-10-10T09:00:00Z");
        let cron = |tz: Option<&str>| ScheduleKind::Cron {
            expr: "0 9 * * *".into(),
            tz: tz.map(str::to_string),
        };
        assert_eq!(cron(None).display(), "cron '0 9 * * *'");
        assert_eq!(
            cron(Some("Asia/Tokyo")).display(),
            "cron '0 9 * * *' (Asia/Tokyo)"
        );
        assert_eq!(ScheduleKind::Idle { minutes: 5 }.display(), "idle 5m");
    }

    #[test]
    fn task_description_prefers_the_message_then_the_job_name() {
        let job = |action| CronJob {
            id: "j".into(),
            name: "standup".into(),
            principal_id: PrincipalId("alice".into()),
            schedule: ScheduleKind::Idle { minutes: 1 },
            action,
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now(),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: None,
        };
        let send = |message: &str| CronJobAction::Send {
            message: message.into(),
            target: None,
            model: None,
            when: None,
        };
        assert_eq!(
            job(send("check the queue")).task_description(),
            "check the queue"
        );
        assert_eq!(job(send("")).task_description(), "scheduled job 'standup'");
        let tool = CronJobAction::SpawnTool {
            tool_name: "Read".into(),
            tool_params: serde_json::json!({}),
            wake_on_completion: None,
            timeout_secs: None,
        };
        assert_eq!(job(tool).task_description(), "scheduled job 'standup'");
    }

    #[test]
    fn durations_accept_every_unit() {
        for (input, ms) in [
            ("1500", 1_500),
            ("30s", 30_000),
            ("5m", 300_000),
            ("2h", 7_200_000),
            ("1d", 86_400_000),
            ("1w", 604_800_000),
            (" 3m ", 180_000),
        ] {
            assert_eq!(parse_duration_ms(input).unwrap(), ms, "{input}");
        }
        for bad in ["", "m", "1.5h", "-1s", "5天", "99999999999999999d"] {
            assert!(parse_duration_ms(bad).is_err(), "{bad:?}");
        }
    }

    /// An interval too long for a date is refused, not wrapped to one that
    /// is always due.
    #[test]
    fn an_interval_past_the_last_date_is_refused() {
        let now = Utc::now();
        for every_ms in [u64::MAX, i64::MAX as u64] {
            assert!(calculate_next_run(&ScheduleKind::Every { every_ms }, now).is_err());
        }
    }

    /// A cron expression whose year has passed never fires again.
    #[test]
    fn an_exhausted_cron_expression_is_parked() {
        for tz in [None, Some("Asia/Tokyo".to_string())] {
            let once = ScheduleKind::Cron {
                expr: "0 0 9 1 1 * 2027".into(),
                tz,
            };
            let before = DateTime::parse_from_rfc3339("2026-10-10T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc);
            let fires = calculate_next_run(&once, before).unwrap();
            assert_eq!(fires.date_naive().to_string(), "2027-01-01");
            assert!(validate_cron_occurs(&once, before).is_ok());

            assert!(
                calculate_next_run(&once, fires).unwrap()
                    > fires + chrono::Duration::days(365 * 99)
            );
            let refused = validate_cron_occurs(&once, fires).unwrap_err();
            assert!(refused.to_string().contains("no time left"), "{refused}");
        }
    }

    /// Next-fire computation for every schedule kind. A one-shot whose
    /// time has passed, and an idle job, must land far in the future or
    /// they would re-fire on every poll.
    #[test]
    fn next_run_for_each_schedule_kind() {
        let after = DateTime::parse_from_rfc3339("2026-10-10T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let far = after + chrono::Duration::days(365 * 99);

        let past = ScheduleKind::At {
            at: "2026-10-09T00:00:00Z".into(),
        };
        assert!(calculate_next_run(&past, after).unwrap() > far);
        let future = ScheduleKind::At {
            at: "2026-10-11T00:00:00Z".into(),
        };
        assert_eq!(
            calculate_next_run(&future, after).unwrap(),
            after + chrono::Duration::days(1)
        );
        assert_eq!(
            calculate_next_run(&ScheduleKind::Every { every_ms: 90_000 }, after).unwrap(),
            after + chrono::Duration::seconds(90)
        );
        assert!(calculate_next_run(&ScheduleKind::Idle { minutes: 5 }, after).unwrap() > far);

        // 09:00 Tokyo is 00:00 UTC; the next occurrence after midnight
        // UTC is the following day's.
        let tokyo = ScheduleKind::Cron {
            expr: "0 9 * * *".into(),
            tz: Some("Asia/Tokyo".into()),
        };
        assert_eq!(
            calculate_next_run(&tokyo, after).unwrap(),
            after + chrono::Duration::days(1)
        );
        let utc = ScheduleKind::Cron {
            expr: "30 6 * * *".into(),
            tz: None,
        };
        assert_eq!(
            calculate_next_run(&utc, after).unwrap(),
            after + chrono::Duration::minutes(6 * 60 + 30)
        );
    }

    /// A run that finishes before its own slot must not re-fire that slot.
    #[test]
    fn anchored_interval_never_repeats_the_scheduled_slot() {
        let scheduled = DateTime::parse_from_rfc3339("2026-08-07T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let early = scheduled - chrono::Duration::seconds(10);
        assert_eq!(
            calculate_next_interval_anchored(scheduled, 60_000, early),
            scheduled + chrono::Duration::seconds(60)
        );
    }

    #[test]
    fn cron_job_roundtrip() {
        let job = CronJob {
            id: "test-1".into(),
            name: "test".into(),
            principal_id: PrincipalId("alice".into()),
            schedule: ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "Read".into(),
                tool_params: serde_json::json!({"path": "/tmp/x"}),
                wake_on_completion: Some(true),
                timeout_secs: Some(3600),
            },
            delete_after_run: false,
            enabled: true,
            created_at: chrono::Utc::now(),
            next_run: chrono::Utc::now(),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: None,
        };
        let json = serde_json::to_string(&job).unwrap();
        let back: CronJob = serde_json::from_str(&json).unwrap();
        assert_eq!(format!("{:?}", job), format!("{:?}", back));
    }

    /// Phase 3 (2026-08-15): legacy Send jobs (written before the
    /// `target` field existed) must deserialize with `target: None` —
    /// the wire change is backward-compatible by serde default.
    #[test]
    fn send_target_defaults_to_none_on_legacy_json() {
        let legacy = serde_json::json!({"kind": "send", "message": "hello"});
        let action: CronJobAction = serde_json::from_value(legacy).unwrap();
        let CronJobAction::Send {
            message, target, ..
        } = action
        else {
            panic!("expected Send action");
        };
        assert_eq!(message, "hello");
        assert_eq!(target, None);

        // `None` is skipped on serialize, so a legacy job re-written by
        // a new binary stays byte-compatible with the old shape.
        let json = serde_json::to_value(&CronJobAction::Send {
            message: "hello".into(),
            target: None,
            model: None,
            when: None,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "send", "message": "hello"})
        );
    }

    /// `"trunk"` is the only accepted target; anything else is a
    /// structured error at BOTH the serde boundary and the explicit
    /// validator (struct-literal construction bypasses serde).
    #[test]
    fn send_target_validation() {
        let ok: CronJobAction = serde_json::from_value(
            serde_json::json!({"kind": "send", "message": "m", "target": "trunk"}),
        )
        .unwrap();
        let CronJobAction::Send { target, .. } = &ok else {
            panic!("expected Send action");
        };
        assert_eq!(target.as_deref(), Some(SEND_TARGET_TRUNK));

        let err = serde_json::from_value::<CronJobAction>(
            serde_json::json!({"kind": "send", "message": "m", "target": "bogey"}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("invalid cron Send target 'bogey'"),
            "got: {err}"
        );

        assert!(validate_send_target(&None).is_ok());
        assert!(validate_send_target(&Some("trunk".to_string())).is_ok());
        let err = validate_send_target(&Some("bogey".to_string())).unwrap_err();
        assert!(
            err.to_string().contains("invalid cron Send target 'bogey'"),
            "got: {err}"
        );
    }

    /// Phase 3b (2026-08-15): trunk-targeted Send jobs with an `Every`
    /// schedule below [`TRUNK_MIN_INTERVAL_MS`] are refused (token-burn
    /// guard); everything else passes. Phase 7: the trunk is the
    /// DEFAULT target, so `None` is held to the same floor.
    #[test]
    fn trunk_send_interval_floor() {
        let trunk = Some(SEND_TARGET_TRUNK.to_string());

        // Below the floor → structured error naming the floor.
        let err = validate_trunk_send_interval(&ScheduleKind::Every { every_ms: 30_000 }, &trunk)
            .unwrap_err();
        assert!(err.to_string().contains("every_ms >= 60000"), "got: {err}");
        // Phase 7: the DEFAULT target is the trunk — same floor.
        let err = validate_trunk_send_interval(&ScheduleKind::Every { every_ms: 30_000 }, &None)
            .unwrap_err();
        assert!(err.to_string().contains("every_ms >= 60000"), "got: {err}");

        // At and above the floor → accepted.
        validate_trunk_send_interval(&ScheduleKind::Every { every_ms: 60_000 }, &trunk).unwrap();
        validate_trunk_send_interval(&ScheduleKind::Every { every_ms: 300_000 }, &trunk).unwrap();

        // Unknown targets pass through here (rejected by
        // `validate_send_target` instead) — the floor only concerns
        // trunk-bound jobs.
        validate_trunk_send_interval(
            &ScheduleKind::Every { every_ms: 30_000 },
            &Some("bogey".to_string()),
        )
        .unwrap();

        // At / Cron / Idle are exempt even for trunk targets.
        validate_trunk_send_interval(
            &ScheduleKind::At {
                at: "2099-01-01T00:00:00Z".into(),
            },
            &trunk,
        )
        .unwrap();
        validate_trunk_send_interval(
            &ScheduleKind::Cron {
                expr: "* * * * *".into(),
                tz: None,
            },
            &trunk,
        )
        .unwrap();
        validate_trunk_send_interval(&ScheduleKind::Idle { minutes: 1 }, &trunk).unwrap();
    }

    /// PR-4b — `peko channel poll` cron recipe. A `SpawnTool` job
    /// targeting `ChannelRead` must round-trip through the on-disk
    /// cron schedule (which is what the CLI and daemon both parse),
    /// so the recipe documented in `docs/user-guide/CLI_REFERENCE.md`
    /// is wire-compatible with the cron engine.
    #[test]
    fn cron_channel_poll_recipe_roundtrips_as_spawn_tool() {
        // The exact CLI invocation from the recipe doc:
        //   peko cron add --principal bob --tool ChannelRead \
        //     --params '{"channel":"chan_a1b2c3d4","limit":50}' \
        //     --every 30000
        let job = CronJob {
            id: "test-channel-poll".into(),
            name: "channel-poll-bob".into(),
            principal_id: PrincipalId("bob".into()),
            schedule: ScheduleKind::Every { every_ms: 30_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "ChannelRead".into(),
                tool_params: serde_json::json!({
                    "channel": "chan_a1b2c3d4",
                    "limit": 50,
                }),
                wake_on_completion: Some(true),
                timeout_secs: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: chrono::Utc::now(),
            next_run: chrono::Utc::now(),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: None,
        };

        let json = serde_json::to_string(&job).unwrap();
        let back: CronJob = serde_json::from_str(&json).unwrap();

        // The dispatch surface must name `ChannelRead` exactly so the
        // engine can resolve it through `ToolingRuntime::list_tools`.
        let CronJobAction::SpawnTool {
            tool_name,
            tool_params,
            ..
        } = &back.action
        else {
            panic!(
                "expected SpawnTool action, got {:?}",
                back.action.kind_label()
            )
        };
        assert_eq!(tool_name, "ChannelRead", "tool name must be ChannelRead");
        assert_eq!(tool_params["channel"], "chan_a1b2c3d4");
        assert_eq!(tool_params["limit"], 50);

        // And the recipe should also be reachable through the
        // canonical `render_job_list` shape the CLI displays.
        let rendered = render_job_list(vec![back]);
        let entry = &rendered["jobs"][0];
        assert_eq!(entry["tool"], "ChannelRead");
        assert_eq!(entry["params"]["channel"], "chan_a1b2c3d4");
    }
}

mod tool;
pub use tool::CronTool;

#[cfg(test)]
mod tool_tests;
