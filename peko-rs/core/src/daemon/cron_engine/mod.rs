//! Cron execution engine for the daemon
//!
//! Encapsulates job polling, idle detection, delivery, and audit
//! logging. Keeps the daemon's main loop focused on lifecycle and
//! shutdown.

use crate::async_exec::executor::{AsyncTaskStatus, AsyncToolConfig};
use crate::common::authority::{RuntimeAuthority, TierPath};
use crate::common::disruption::ModelUnusable;
use crate::common::paths::PathResolver;
use crate::principal::manager::PrincipalManager;
#[cfg(test)]
use crate::principal::router::{ChannelContext, ChannelKind};
use crate::tools::runtime::ToolingRuntime;
use anyhow::Result;
use chrono::{DateTime, Utc};
use futures::FutureExt;
use peko_auth::caller::CallerContext;
use peko_cron::{CronJob, CronJobAction, CronRun, CronScheduler, IdleDetector};
use peko_observability::Observability;
use peko_subject::PrincipalId;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

mod nudge;

/// Self-contained cron subsystem.
#[derive(Clone)]
pub struct CronEngine {
    /// Per-principal scheduler map (Phase A, keyed by `PrincipalId`
    /// since Phase B). Each loaded principal's cron schedule file is
    /// held as its own `CronScheduler` so writes from the IPC handler
    /// at `<resolver>.cron_schedule(name)` are visible to the engine's
    /// poll loop without a global cache. Pre-Phase A this was a single
    /// `Arc<CronScheduler>` pointing at `<data_dir>/cron.json`.
    ///
    /// **Phase B.** The hash key is `PrincipalId` (stable DID) so the
    /// engine's identity survives a principal rename. The on-disk
    /// schedule file is still keyed by name
    /// (`<resolver>.cron_schedule(name)`); we resolve DID → name
    /// through `PrincipalManager::get` before touching the file.
    schedulers: Arc<Mutex<HashMap<PrincipalId, Arc<CronScheduler>>>>,
    /// First-open recovery is per schedule path, not principal-id spelling:
    /// the generated id and DID can resolve to the same schedule. Clones
    /// share this set so neither alias can close a current-lifetime run.
    initialized_schedules: Arc<Mutex<HashSet<PathBuf>>>,
    /// Serialize admission across manual triggers and polling in this daemon.
    /// Persist the run before returning its id or spawning its execution.
    run_admission: Arc<Mutex<()>>,
    path_resolver: PathResolver,
    /// **Phase C.** Engine-internal `RuntimeAuthority` for the
    /// `local_cron_schedule_runtime_for_name` accessor. The engine writes
    /// cron files on behalf of the principal owner (not a peer session), so
    /// the ownership gate is intentionally bypassed. Built once
    /// at construction via `RuntimeAuthority::for_runtime(...)`.
    authority: Arc<RuntimeAuthority>,
    idle_detector: Arc<IdleDetector>,
    observability: Arc<Observability>,
    principal_manager: Option<Arc<PrincipalManager>>,
    /// Held weakly so the cron engine never keeps the daemon's core alive.
    tooling: Weak<ToolingRuntime>,
    /// ADR-086 nudges per principal (budget and in-flight pending flags).
    nudges: Arc<Mutex<nudge::NudgeBook>>,
    /// What each job whose model could not be used was called with
    /// (`LlmResolver::settings_print`), by its peko and id. In
    /// memory: after a restart nobody knows what changed meanwhile, so
    /// such a job tries once.
    refused_with: Arc<Mutex<HashMap<(PrincipalId, String), u64>>>,
}

/// How a message job's fire ended.
struct SendRun {
    status: String,
    output: Option<String>,
    /// Why its model could not be used, when that is what failed it.
    model: Option<ModelUnusable>,
    /// Its turn is parked and goes on by itself (ADR-089 D2).
    parked: bool,
}

impl SendRun {
    fn ended(status: &str, output: String) -> Self {
        Self {
            status: status.to_string(),
            output: Some(output),
            model: None,
            parked: false,
        }
    }

    /// Its turn ended in `error`, which the run records as `output`.
    fn turn_failed(error: &str, output: String) -> Self {
        let failure = TurnFailure::of(error);
        Self {
            model: failure.model(),
            ..Self::ended(failure.status(), output)
        }
    }

    /// The same, for a turn that ran in `session`.
    fn turn_failed_in(
        principal: &crate::principal::Principal,
        session: &str,
        error: &str,
        output: String,
    ) -> Self {
        Self {
            parked: principal.parking.get(session).is_some(),
            ..Self::turn_failed(error, output)
        }
    }
}

/// What the error of a job's turn asks for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TurnFailure {
    /// Waiting fixes it (ADR-089 D6).
    Deferred,
    Failed,
    /// The owner has to change the key or the model.
    Model(ModelUnusable),
}

impl TurnFailure {
    fn of(error: &str) -> Self {
        // A busy session names itself; its id is no status code.
        if crate::session::ownership::is_run_active_message(error) {
            return Self::Failed;
        }
        if let Some(why) = crate::common::disruption::model_unusable(error) {
            return Self::Model(why);
        }
        let kind = crate::common::disruption::failure_kind(&anyhow::anyhow!(error.to_string()));
        if kind == crate::common::disruption::FAILED {
            Self::Failed
        } else {
            Self::Deferred
        }
    }

    fn status(self) -> &'static str {
        match self {
            Self::Deferred => peko_cron::DEFERRED_STATUS,
            Self::Failed => "failed",
            Self::Model(_) => peko_cron::MODEL_UNUSABLE_STATUS,
        }
    }

    fn model(self) -> Option<ModelUnusable> {
        match self {
            Self::Model(why) => Some(why),
            Self::Deferred | Self::Failed => None,
        }
    }
}

/// What a seed's bootstrap commands (issue #818) leave for the first
/// turn they run ahead of.
enum BootstrapGate {
    /// The job has none to run.
    None,
    /// They are done; the turn runs.
    Continue,
    /// They are done and end genesis: no turn, no model. The text is the
    /// run's output.
    Finished(String),
    /// One failed: no turn. The text names the step and why.
    Failed(String),
}

/// The stamp `whose` turn left on work that `job` comes back to, re-derived
/// for the compartment `stamp` is in, and only ever lowered.
async fn reentered(
    principal: &Arc<crate::principal::Principal>,
    channels: Option<Arc<dyn peko_channel::ChannelPort>>,
    whose: &peko_tools_core::ActingFor,
    stamp: peko_tools_core::ActingFor,
    job: &CronJob,
) -> peko_tools_core::ActingFor {
    let stamps = crate::principal::trust::stamps_for(principal, channels);
    let mut entered =
        crate::principal::trust::job_stamp(&stamps, whose, stamp.compartment, &job.id).await;
    entered.origin_actor.clone_from(&whose.origin_actor);
    entered
}

impl CronEngine {
    /// Create a new cron engine.
    ///
    /// `path_resolver` is the typed resolver; cron state for each
    /// principal lives at `<resolver>.cron_schedule(name)`.
    /// Tool jobs run on the owning principal's executor (its Async
    /// runtime's, against the manager's shared inbox registry). `tooling`
    /// is held weakly so the cron engine never keeps the daemon's core
    /// alive past its natural lifetime.
    pub fn new(
        path_resolver: PathResolver,
        idle_detector: Arc<IdleDetector>,
        observability: Arc<Observability>,
        principal_manager: Option<Arc<PrincipalManager>>,
        tooling: Weak<ToolingRuntime>,
    ) -> Self {
        Self {
            schedulers: Arc::new(Mutex::new(HashMap::new())),
            initialized_schedules: Arc::new(Mutex::new(HashSet::new())),
            run_admission: Arc::new(Mutex::new(())),
            path_resolver: path_resolver.clone(),
            authority: Arc::new(RuntimeAuthority::for_runtime(path_resolver)),
            idle_detector,
            observability,
            principal_manager,
            tooling,
            nudges: Arc::new(Mutex::new(nudge::NudgeBook::default())),
            refused_with: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The task registry of the principal that owns cron state under
    /// `key` (a job's principal id, usually its DID).
    async fn owner_registry(
        &self,
        key: &PrincipalId,
    ) -> Option<crate::async_exec::executor::SharedAsyncTaskRegistry> {
        let tooling = self.tooling.upgrade()?;
        let owner = match &self.principal_manager {
            Some(pm) => resolve_principal(pm, key)
                .await
                .map_or_else(|| key.clone(), |p| p.id.clone()),
            None => key.clone(),
        };
        Some(tooling.task_registry_for(&owner))
    }

    /// Status of a fired task in its owner's registry; `None` when the
    /// registry no longer holds it.
    async fn task_status(&self, key: &PrincipalId, task_id: &str) -> Option<AsyncTaskStatus> {
        self.owner_registry(key)
            .await?
            .read()
            .await
            .check_status(&task_id.to_string())
    }

    /// Look up (or lazily construct) the `CronScheduler` for a given
    /// principal. Each principal's schedule file is opened on demand
    /// and cached in `schedulers` so repeated polls are cheap. The
    /// returned scheduler points at
    /// `<resolver>.cron_schedule(principal_name)` and any writes go
    /// straight back to the typed Local-tier path.
    ///
    /// **Phase B.** The in-memory key is the principal's stable DID.
    /// The on-disk file is keyed by the principal's display name; we
    /// resolve DID → name via `PrincipalManager::get` (the manager is
    /// the canonical authority on the DID ↔ name binding) and fall
    /// back to the disk scan in `PathResolver::lookup_principal_name`
    /// when the manager has not loaded the principal yet (cold start,
    /// test contexts).
    /// ADR-142: the peko's folder moved (it was renamed): its scheduler
    /// opens the schedule at the new path on next use.
    pub async fn forget_principal(&self, principal_id: &PrincipalId) {
        self.schedulers.lock().await.remove(principal_id);
    }

    async fn scheduler_for(&self, principal_id: &PrincipalId) -> Result<Arc<CronScheduler>> {
        let mut map = self.schedulers.lock().await;
        if let Some(existing) = map.get(principal_id) {
            return Ok(existing.clone());
        }
        // Resolve DID → name via the manager-aware helper (which also
        // falls back to a disk scan). Then hand the resolved name to the
        // engine-internal authority accessor — it bypasses the
        // ownership gate because the engine writes on behalf of the
        // principal owner (ActorRef::Public), not on behalf of a peer.
        // The principal's `[[permissions]]` ACL is the only gate at this
        // layer.
        let principal_name = self
            .principal_name_for(principal_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("peko '{principal_id}' not found on disk"))?;
        let path = self
            .authority
            .local_cron_schedule_runtime_for_name(&principal_name)
            .map_err(|e| anyhow::anyhow!("cron path for {principal_id}: {e}"))?
            .to_path_buf();
        let scheduler = Arc::new(
            CronScheduler::new(&path)
                .map_err(|e| anyhow::anyhow!("cron scheduler init for {principal_id}: {e}"))?,
        );
        let mut initialized = self.initialized_schedules.lock().await;
        if !initialized.contains(&path) {
            recover_interrupted_runs(&scheduler)?;
            // Reconcile attached ids immediately on a fresh lifetime. Waiting
            // for the hourly janitor would suppress otherwise-due ticks.
            for run in scheduler.list_running_runs()? {
                if let Some(task_id) = run.output.as_ref() {
                    if self.task_status(principal_id, task_id).await.is_none() {
                        finalize_missing_task(
                            &scheduler,
                            &run,
                            task_id,
                            peko_cron::INTERRUPTED_STATUS,
                        )?;
                    }
                }
            }
            initialized.insert(path);
        }
        map.insert(principal_id.clone(), scheduler.clone());
        Ok(scheduler)
    }

    /// Resolve the on-disk name for a `PrincipalId`. Tries the
    /// loaded `PrincipalManager` first (cheap HashMap lookup by id or
    /// DID), then falls back to a best-effort scan of
    /// `principals_root_dir` via `PathResolver::lookup_principal_name`.
    ///
    /// **Phase B.** The manager stores `Principal`s keyed by an
    /// internal generated `PrincipalId`, but the wire identity
    /// (`CronJob::principal_id`, `ActorRef::Principal`, on-disk
    /// `peko.toml`'s `did` field) is the DID. The two are not
    /// the same in the freshly-created case, so we try both lookups:
    /// id first (the manager's primary key), then DID (the wire
    /// identity that cron jobs carry).
    async fn principal_name_for(&self, principal_id: &PrincipalId) -> Option<String> {
        if let Some(pm) = self.principal_manager.as_ref() {
            if let Some(p) = resolve_principal(pm, principal_id).await {
                return Some(p.name().await);
            }
        }
        self.path_resolver.lookup_principal_name(principal_id)
    }

    /// Test hook: install a pre-built `CronScheduler` for the named
    /// principal. Used by reconciler tests that don't go through the
    /// engine's normal manager-driven lookup path.
    #[cfg(test)]
    pub(crate) async fn install_scheduler_for_test(
        &self,
        principal_id: &PrincipalId,
        scheduler: Arc<CronScheduler>,
    ) {
        let mut map = self.schedulers.lock().await;
        map.insert(principal_id.clone(), scheduler);
    }

    /// Enumerate the loaded principals (best-effort) and return
    /// `(principal_id, scheduler)` pairs. If `principal_manager` is
    /// `None` (test contexts), fall back to the cached schedulers.
    ///
    /// **Phase B.** Walks the loaded principals by `PrincipalId`,
    /// resolving each to a scheduler lazily through `scheduler_for`.
    async fn all_schedulers(&self) -> Vec<(PrincipalId, Arc<CronScheduler>)> {
        if let Some(pm) = self.principal_manager.as_ref() {
            let principals = pm.list_all().await;
            let mut out = Vec::with_capacity(principals.len());
            for p in principals {
                let id = PrincipalId::from_did(&p.did().await);
                match self.scheduler_for(&id).await {
                    Ok(s) => out.push((id, s)),
                    Err(e) => warn!("Skipping principal '{id}' in cron poll: {e}"),
                }
            }
            out
        } else {
            let map = self.schedulers.lock().await;
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        }
    }

    // ------------------------------------------------------------------
    // Public entry points called by the daemon's select! loop
    // ------------------------------------------------------------------

    /// Check for time-based due jobs and execute them.
    pub async fn check_and_run(&self) -> Result<()> {
        let due_jobs = self.due_jobs(Utc::now()).await;
        if !due_jobs.is_empty() {
            info!("⏰ Found {} job(s) due for execution", due_jobs.len());
            for job in due_jobs {
                // Detach per-job execution so a slow `Send` job
                // (which awaits the principal's LLM turn) does not
                // block other due jobs in the same poll tick.
                // `CronEngine` is cheaply cloneable (all fields are
                // `Arc`); the spawned task owns its own clone.
                let engine = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = engine.execute_job(job).await {
                        error!("Failed to execute job: {}", e);
                    }
                });
            }
        }
        Ok(())
    }

    /// The time-based jobs due at `now`, across all loaded principals.
    /// Each principal's scheduler points at its typed Local-tier
    /// schedule file.
    async fn due_jobs(&self, now: DateTime<Utc>) -> Vec<CronJob> {
        let pairs = self.all_schedulers().await;
        let mut due_jobs: Vec<CronJob> = Vec::new();
        for (name, scheduler) in &pairs {
            self.retry_changed_models(scheduler, now).await;
            match scheduler.due_jobs(now) {
                Ok(mut j) => due_jobs.append(&mut j),
                Err(e) => warn!("cron due_jobs for {name} failed: {e}"),
            }
        }
        due_jobs
    }

    /// What `job`'s model calls are made with now: the model it runs on,
    /// that model's catalog entry and its key. Read on the poll, so it
    /// catches a change however it was made: in the app, on the command
    /// line, or by hand in `peko.toml`. `None` for a job that calls none.
    async fn model_settings(&self, job: &CronJob) -> Option<u64> {
        if matches!(&job.action, CronJobAction::SpawnTool { tool_name, .. } if tool_name != "Agent")
        {
            return None;
        }
        let pm = self.principal_manager.as_ref()?;
        let resolver = pm.llm_resolver()?;
        let principal = resolve_principal(pm, &job.principal_id).await?;
        principal.reload_config_if_changed().await;
        let model = match job.own_model() {
            Some(model) => Some(model.to_string()),
            None => principal.config.read().await.preferred_model_id.clone(),
        };
        Some(resolver.settings_print(model.as_deref()).await)
    }

    /// Bring the jobs that wait for a usable model forward when the key or
    /// the model changed since they last tried. The hourly try stays
    /// for what this does not see, a plan paid at the provider say.
    async fn retry_changed_models(&self, scheduler: &CronScheduler, now: DateTime<Utc>) {
        let waiting = match scheduler.list_jobs(false) {
            Ok(jobs) => jobs.into_iter().filter(CronJob::waits_for_model),
            // `due_jobs` reads the same file next, and says so.
            Err(_) => return,
        };
        for job in waiting {
            let Some(settings) = self.model_settings(&job).await else {
                continue;
            };
            let key = (job.principal_id.clone(), job.id.clone());
            if self.refused_with.lock().await.insert(key, settings) == Some(settings) {
                continue;
            }
            match scheduler.retry_model_now(&job.id, now) {
                Ok(true) => info!(job = %job.id, "its model's settings changed; it fires sooner"),
                Ok(false) => {}
                Err(e) => warn!(job = %job.id, "could not bring the job forward: {e:#}"),
            }
        }
    }

    /// Check for idle-triggered jobs and execute if conditions are met.
    pub async fn check_idle(&self) -> Result<()> {
        for job in self.due_idle_jobs(Utc::now()).await {
            // Detach per-job execution (same rationale as
            // `check_and_run`).
            let engine = self.clone();
            tokio::spawn(async move {
                if let Err(e) = engine.execute_job(job).await {
                    error!("Failed to execute idle job: {}", e);
                }
            });
        }
        Ok(())
    }

    /// The `Idle` jobs due at `now`: once per idle stretch, idle long
    /// enough and not run since the principal was last active.
    async fn due_idle_jobs(&self, now: DateTime<Utc>) -> Vec<CronJob> {
        use peko_cron::ScheduleKind;

        let pairs = self.all_schedulers().await;
        let mut idle_jobs: Vec<CronJob> = Vec::new();
        for (name, scheduler) in &pairs {
            match scheduler.idle_jobs(false) {
                Ok(mut j) => idle_jobs.append(&mut j),
                Err(e) => warn!("cron idle_jobs for {name} failed: {e}"),
            }
        }
        if idle_jobs.is_empty() {
            return Vec::new();
        }

        debug!("Checking {} idle-triggered jobs", idle_jobs.len());

        let mut due = Vec::new();
        for job in idle_jobs {
            if peko_cron::idle_try_is_too_soon(&job, now) {
                continue;
            }
            if let ScheduleKind::Idle { minutes } = &job.schedule {
                // Activity is keyed by the principal's runtime id; a job
                // may carry the DID instead (pre-id configs), so resolve
                // through the manager.
                let principal_id = match self.principal_manager.as_ref() {
                    Some(pm) => resolve_principal(pm, &job.principal_id)
                        .await
                        .map_or_else(|| job.principal_id.0.clone(), |p| p.id.0.clone()),
                    None => job.principal_id.0.clone(),
                };
                if self
                    .idle_detector
                    .idle_job_due(&principal_id, *minutes, job.last_run, now)
                    .await
                {
                    info!(
                        "⏸️  Principal '{}' idle for {} minutes, executing job '{}'",
                        principal_id, minutes, job.name
                    );
                    due.push(job);
                }
            }
        }
        due
    }

    // Handle a system event and trigger matching event-triggered jobs.
    // ------------------------------------------------------------------
    // Job execution
    // ------------------------------------------------------------------

    /// Manually trigger a job by id, walking the loaded principals'
    /// schedulers to find the owner. Returns the engine's `run_id`
    /// on fire; coalesces with any in-flight run for the same job
    /// (manual triggers and poll-cycle fires share the coalescing
    /// rule — a manual trigger against a running job returns the
    /// existing in-flight `run_id` and does NOT spawn a second
    /// execution).
    ///
    /// Called by the `Cron action trigger` tool (via the daemon's
    /// `DaemonCronAdapter`). A manual trigger ignores the job's
    /// `enabled` flag — firing a paused job is the debugging path
    /// ("verify the wiring before re-enabling").
    ///
    /// Errors:
    /// - `"job {id} not found"` if `principal_id`'s schedule has no such job.
    /// - `"cron lookup"` for low-level scheduler failures.
    pub async fn execute_job_for_id(
        &self,
        principal_id: &PrincipalId,
        job_id: &str,
    ) -> Result<String> {
        Ok(self.trigger_job(principal_id, job_id).await?.0)
    }

    /// `execute_job_for_id`, also returning the spawned execution's
    /// handle (`None` when the trigger coalesced with a run in flight).
    async fn trigger_job(
        &self,
        principal_id: &PrincipalId,
        job_id: &str,
    ) -> Result<(String, Option<tokio::task::JoinHandle<()>>)> {
        // Job ids are unique per principal only (every principal has the
        // seeded `keepalive` and `memory` jobs), so look in the caller's
        // own schedule.
        let scheduler = self.scheduler_for(principal_id).await?;
        let Some(job) = scheduler
            .get_job(job_id)
            .map_err(|e| anyhow::anyhow!("cron lookup: {e}"))?
        else {
            return Err(anyhow::anyhow!("job {job_id} not found"));
        };

        // Coalesce: if there is an in-flight run for this job, return
        // its run_id and do NOT spawn a duplicate execution.
        let (run, admitted) = self.reserve_run(&job).await?;
        if !admitted {
            info!(
                "⏰ Job '{}' already running as run_id={}; coalescing manual trigger",
                job.name, run.id
            );
            return Ok((run.id, None));
        }

        // Spawn the execution. Same rationale as `check_and_run`:
        // a slow `Send` job must not block the IPC handler that
        // queued the trigger.
        let run_id = run.id.clone();
        let engine = self.clone();
        let job_id_for_log = job.id.clone();
        let handle = tokio::spawn(async move {
            if let Err(e) = engine.execute_reserved_job(job, run).await {
                error!("manual-trigger job {job_id_for_log} failed: {e}");
            }
        });
        Ok((run_id, Some(handle)))
    }

    async fn execute_job(&self, job: CronJob) -> Result<()> {
        if self.defer_for_stop(&job).await? {
            return Ok(());
        }
        // Issue #818: a seed's bootstrap commands run before its model is
        // looked at, so a model that is not there yet (the commands may
        // be what sets it up) does not hold the first turn back.
        if !self.bootstrap_waits(&job).await && self.defer_for_disruption(&job).await? {
            return Ok(());
        }
        if self.quiet_tick(&job).await? {
            return Ok(());
        }
        let (run, admitted) = self.reserve_run(&job).await?;
        if !admitted {
            info!(
                "⏭️  Job '{}' already has a run in flight; skipping this fire",
                job.name
            );
            return Ok(());
        }
        self.execute_reserved_job(job, run).await
    }

    /// ADR-083: settle a due `when: attention` fire as a quiet tick when
    /// nothing waits on the principal and the job's last turn is recent.
    /// The schedule advances, `last_status` reads `quiet`, and no run row
    /// is written and no model called. Returns whether the fire was
    /// quiet. Manual triggers never come here: they always run.
    async fn quiet_tick(&self, job: &CronJob) -> Result<bool> {
        if !matches!(job.action, CronJobAction::Send { .. }) {
            return Ok(false);
        }
        match crate::principal::genesis::fire_when(job) {
            peko_cron::FireWhen::Always => return Ok(false),
            peko_cron::FireWhen::Quiet => return self.hold_for_quiet(job).await,
            peko_cron::FireWhen::Attention => {}
        }
        // Its hourly try is how a job that waits for a usable model finds
        // out that it has one.
        if job.waits_for_model() {
            return Ok(false);
        }
        let now = Utc::now();
        // No activity, no round: it has no longest quiet stretch.
        let round = job.id == crate::principal::genesis::ROUND_JOB_ID;
        if !round && !crate::principal::quiet_tick::may_stay_quiet(job, now) {
            return Ok(false);
        }
        let Some(pm) = self.principal_manager.as_ref() else {
            return Ok(false);
        };
        let Some(principal) = resolve_principal(pm, &job.principal_id).await else {
            return Ok(false);
        };
        let scheduler = self.scheduler_for(&job.principal_id).await?;
        // A run still in flight is the admission path's business.
        if scheduler
            .list_running_runs()?
            .iter()
            .any(|run| run.job_id == job.id)
        {
            return Ok(false);
        }
        if round {
            // A new peko finishes its first turns before it looks around.
            let organized = principal.config.read().await.boot_state()
                == crate::principal::config::BootState::Organized;
            if organized {
                let look = self
                    .look(
                        pm,
                        &principal,
                        &crate::principal::routers::root::round_session_id(),
                    )
                    .await;
                if crate::principal::quiet_tick::round_due(job, &look.news, now) {
                    return Ok(false);
                }
            }
            self.record_quiet(&scheduler, job, now).await?;
            return Ok(true);
        }
        let trunk_key = crate::principal::routers::root::trunk_session_id();
        let session = self
            .resolve_origin_session(&principal, job, &trunk_key)
            .await;
        let channels = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port());
        // A job that cannot fire should fail visibly in its run, not
        // hide behind quiet ticks.
        let Ok(stamp) =
            crate::principal::trust::cron_job_stamp(&principal, channels.clone(), job, &session)
                .await
        else {
            return Ok(false);
        };
        let jobs = scheduler.list_jobs(true)?;
        let waiting = crate::principal::quiet_tick::what_waits(
            &principal,
            channels,
            job,
            &session,
            stamp.is_owner(),
            &jobs,
        )
        .await;
        if !waiting.is_empty() {
            debug!(job = %job.id, "attention fire runs: {}", waiting.join("; "));
            return Ok(false);
        }
        // ADR-096 D1: other pekos' posts wait in their own conversations,
        // and the keepalive runs a turn there.
        if is_trunk_keepalive(job, &session, &trunk_key) {
            if let Some(port) = &self
                .tooling
                .upgrade()
                .and_then(|core| core.services().channel_port())
            {
                let conversations =
                    crate::principal::channel_digest::waiting_conversations(port, &principal).await;
                if !conversations.is_empty() {
                    debug!(
                        job = %job.id,
                        "attention fire runs: {} conversation(s) with other pekos' posts",
                        conversations.len()
                    );
                    return Ok(false);
                }
            }
        }
        self.record_quiet(&scheduler, job, now).await?;
        Ok(true)
    }

    /// Whether `principal`'s rounds are switched on.
    async fn has_rounds(&self, principal: &PrincipalId) -> bool {
        let Ok(scheduler) = self.scheduler_for(principal).await else {
            return false;
        };
        scheduler
            .get_job(crate::principal::genesis::ROUND_JOB_ID)
            .ok()
            .flatten()
            .is_some_and(|job| job.enabled)
    }

    /// What changed since the list's `reader` last looked.
    async fn look(
        &self,
        pm: &Arc<PrincipalManager>,
        principal: &Arc<crate::principal::Principal>,
        reader: &str,
    ) -> crate::principal::activity::Look {
        let channels = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port());
        let requests =
            crate::principal::policy_gate::pending_requests_for_owner(pm, principal, None).await;
        crate::principal::activity::look(
            channels.as_ref(),
            principal,
            &requests,
            reader,
            Utc::now(),
        )
        .await
    }

    /// A due fire of `job` with nothing to do: the schedule moves on.
    async fn record_quiet(
        &self,
        scheduler: &CronScheduler,
        job: &CronJob,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let next_run = match &job.schedule {
            peko_cron::ScheduleKind::Every { every_ms } => {
                peko_cron::calculate_next_interval_anchored(job.next_run, *every_ms, now)
            }
            _ => peko_cron::calculate_next_run(&job.schedule, now)?,
        };
        scheduler.record_quiet(&job.id, next_run)?;
        let _ = self
            .observability
            .audit_with_caller(
                Some(&CallerContext::local().subject()),
                "cron.quiet",
                Some(&job.principal_id.0),
                serde_json::json!({
                    "job_id": job.id,
                    "job_name": job.name,
                    "scheduled_at": job.next_run,
                    "next_run_at": next_run,
                }),
            )
            .await;
        debug!(job = %job.id, "quiet tick; next at {next_run}");
        Ok(())
    }

    /// ADR-089 D6: hold a due model fire while the principal's model lane
    /// is down or its own spending limit is reached — it could only fail.
    /// The fire moves to the disruption's next attempt and reads
    /// `deferred`; it neither runs nor counts as a failure. Returns
    /// whether it was deferred. Manual triggers never come here.
    /// ADR-133 D3: a job made by a run for someone the peko stopped waits
    /// while the stop holds: until a timeout ends, and an hour at a time
    /// for a block. It is not a failure, and it resumes afterwards.
    async fn defer_for_stop(&self, job: &CronJob) -> Result<bool> {
        let Some(creator) = job.created_by.as_ref().filter(|c| !c.is_owner()) else {
            return Ok(false);
        };
        let Ok(actor) = creator.actor.parse::<peko_subject::ActorRef>() else {
            return Ok(false);
        };
        let Some(pm) = self.principal_manager.as_ref() else {
            return Ok(false);
        };
        let Some(principal) = resolve_principal(pm, &job.principal_id).await else {
            return Ok(false);
        };
        let path = crate::principal::stops::path_for(&principal);
        let now = Utc::now();
        let key = match self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port())
        {
            Some(port) => {
                crate::principal::stops::key_of(&peko_channel::PortKeys(port.as_ref()), &actor)
            }
            None => crate::principal::stops::key_of(&peko_subject::CanonicalKeys, &actor),
        };
        let Some(stop) = crate::principal::stops::active(&path, &key, now) else {
            return Ok(false);
        };
        let until = stop.until.unwrap_or(now + chrono::Duration::hours(1));
        self.scheduler_for(&job.principal_id)
            .await?
            .record_deferred(&job.id, until)?;
        info!(job = %job.id, "deferred until {until}: its creator {} is stopped", stop.actor);
        Ok(true)
    }

    /// The peko whose first turn `job` is, with its definition's
    /// bootstrap commands while some are still to run (issue #818).
    async fn bootstrap_due(
        &self,
        job: &CronJob,
    ) -> Option<(
        Arc<crate::principal::Principal>,
        crate::principal::bootstrap::BootstrapConfig,
        std::path::PathBuf,
    )> {
        if job.id != crate::principal::genesis::GENESIS_JOB_ID
            || job.origin_session.is_some()
            || !matches!(job.action, CronJobAction::Send { .. })
        {
            return None;
        }
        let pm = self.principal_manager.as_ref()?;
        let principal = resolve_principal(pm, &job.principal_id).await?;
        principal.reload_config_if_changed().await;
        let config = principal
            .config
            .read()
            .await
            .bootstrap
            .clone()
            .filter(|b| !b.is_empty())?;
        let local = crate::principal::setup_status::local_root(&principal.memory.sessions_dir());
        crate::principal::bootstrap::pending(Some(&config), &local)
            .then_some((principal, config, local))
    }

    /// Whether `job` is a first turn with bootstrap commands still to run.
    async fn bootstrap_waits(&self, job: &CronJob) -> bool {
        self.bootstrap_due(job).await.is_some()
    }

    /// Run the bootstrap commands ahead of `job`'s turn, if it is a first
    /// turn that has some to run (issue #818).
    async fn run_bootstrap(&self, job: &CronJob) -> BootstrapGate {
        let Some((principal, config, local)) = self.bootstrap_due(job).await else {
            return BootstrapGate::None;
        };
        let name = principal.name().await;
        info!(
            "🧱 Running {} bootstrap command(s) for '{name}' before its first turn",
            config.steps.len()
        );
        let outcome = crate::principal::bootstrap::run(
            &config,
            &crate::principal::bootstrap::RunEnv {
                peko: &name,
                principal_id: &principal.id.0,
                workspace: &principal.workspace_path,
                local: &local,
                desk: None,
                principal: Some(&principal),
            },
        )
        .await;
        let _ = self
            .observability
            .audit_with_caller(
                Some(&CallerContext::local().subject()),
                "principal.bootstrap",
                Some(&job.principal_id.0),
                serde_json::json!({
                    "peko": name,
                    "digest": config.digest(),
                    "steps": config.steps.len(),
                    "ok": !matches!(outcome, crate::principal::bootstrap::Outcome::Failed(_)),
                }),
            )
            .await;
        match outcome {
            crate::principal::bootstrap::Outcome::Failed(why) => {
                warn!("bootstrap for '{name}' failed; its first turn does not run");
                BootstrapGate::Failed(why)
            }
            crate::principal::bootstrap::Outcome::Done(
                crate::principal::bootstrap::Then::Finish,
            ) => BootstrapGate::Finished(format!(
                "Bootstrap finished: {} step(s) done. No model was called.",
                config.steps.len()
            )),
            crate::principal::bootstrap::Outcome::Done(
                crate::principal::bootstrap::Then::Continue,
            ) => {
                self.pin_only_model(&principal, &name).await;
                BootstrapGate::Continue
            }
        }
    }

    /// A peko created with no model, whose bootstrap commands have just
    /// run: when they left exactly one model set up, that is its model.
    /// With none or several the first turn says which is missing, as for
    /// any peko.
    async fn pin_only_model(&self, principal: &Arc<crate::principal::Principal>, name: &str) {
        let unset = principal
            .config
            .read()
            .await
            .preferred_model_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty());
        if !unset {
            return;
        }
        let Some(pm) = self.principal_manager.as_ref() else {
            return;
        };
        let Some(resolver) = pm.llm_resolver() else {
            return;
        };
        // The commands may have written the catalog from outside.
        if let Err(e) = resolver.catalog().reload().await {
            debug!("could not re-read the model catalog after bootstrap: {e:#}");
        }
        let enabled = resolver.catalog().list_enabled().await;
        if let [only] = enabled.as_slice() {
            let id = only.id.clone();
            match pm
                .update_config(name, |config| config.preferred_model_id = Some(id.clone()))
                .await
            {
                Ok(_) => info!("'{name}' uses '{id}', the one model its bootstrap set up"),
                Err(e) => warn!("could not set the model of '{name}' after bootstrap: {e}"),
            }
        }
    }

    async fn defer_for_disruption(&self, job: &CronJob) -> Result<bool> {
        let CronJobAction::Send { model, .. } = &job.action else {
            return Ok(false);
        };
        let Some(pm) = self.principal_manager.as_ref() else {
            return Ok(false);
        };
        let Some(principal) = resolve_principal(pm, &job.principal_id).await else {
            return Ok(false);
        };
        let now = Utc::now();
        principal.quota_meter.advance_if_needed(now);
        let until = match principal.quota_meter.check() {
            // The peko's own limit: until it resets.
            Some(limit) => crate::principal::run_failure::disrupted(&anyhow::Error::new(limit))
                .and_then(|d| d.resets_at),
            None => {
                principal.parking.limit_lifted(now);
                let lane = match model {
                    Some(model) => model.clone(),
                    None => principal
                        .config
                        .read()
                        .await
                        .preferred_model_id
                        .clone()
                        .unwrap_or_else(|| "default".to_string()),
                };
                principal
                    .parking
                    .waiting_on(&lane, now)
                    .map(|run| run.next_attempt_at)
            }
        };
        let Some(until) = until else {
            return Ok(false);
        };
        let scheduler = self.scheduler_for(&job.principal_id).await?;
        scheduler.record_deferred(&job.id, until)?;
        let _ = self
            .observability
            .audit_with_caller(
                Some(&CallerContext::local().subject()),
                "cron.deferred",
                Some(&job.principal_id.0),
                serde_json::json!({
                    "job_id": job.id,
                    "job_name": job.name,
                    "scheduled_at": job.next_run,
                    "next_run_at": until,
                }),
            )
            .await;
        info!(job = %job.id, "deferred until {until}: the peko's model or limit is unavailable");
        Ok(true)
    }

    /// ADR-080 D9: hold a due `when: quiet` fire while someone has
    /// talked to the principal within the quiet stretch, up to the
    /// maximum wait. A held fire moves `next_run` to when it may run and
    /// reads `quiet`, like a quiet tick. Returns whether it was held.
    async fn hold_for_quiet(&self, job: &CronJob) -> Result<bool> {
        // Activity is keyed by the runtime id (see `check_idle`).
        let principal_id = match self.principal_manager.as_ref() {
            Some(pm) => resolve_principal(pm, &job.principal_id)
                .await
                .map_or_else(|| job.principal_id.0.clone(), |p| p.id.0.clone()),
            None => job.principal_id.0.clone(),
        };
        let last_activity = self.idle_detector.last_activity(&principal_id).await;
        let Some(until) = crate::principal::quiet_tick::quiet_hold(job, last_activity, Utc::now())
        else {
            return Ok(false);
        };
        let scheduler = self.scheduler_for(&job.principal_id).await?;
        scheduler.record_quiet(&job.id, until)?;
        let _ = self
            .observability
            .audit_with_caller(
                Some(&CallerContext::local().subject()),
                "cron.quiet",
                Some(&job.principal_id.0),
                serde_json::json!({
                    "job_id": job.id,
                    "job_name": job.name,
                    "scheduled_at": job.next_run,
                    "next_run_at": until,
                    "waiting_for": "quiet stretch",
                }),
            )
            .await;
        debug!(job = %job.id, "held for a quiet stretch until {until}");
        Ok(true)
    }

    async fn reserve_run(&self, job: &CronJob) -> Result<(CronRun, bool)> {
        // Manual triggers and timer fires share admission. Hold the short
        // engine-local lock across lookup + persistence, never across tools.
        let scheduler = self.scheduler_for(&job.principal_id).await?;
        let _admission = self.run_admission.lock().await;
        if let Some(run) = scheduler
            .list_running_runs()?
            .into_iter()
            .find(|r| r.job_id == job.id)
        {
            return Ok((run, false));
        }
        let run = CronRun {
            id: Uuid::new_v4().to_string(),
            job_id: job.id.clone(),
            started_at: Utc::now(),
            finished_at: None,
            status: "running".to_string(),
            output: None,
            error: None,
        };
        scheduler.record_run(&run)?;
        Ok((run, true))
    }

    async fn execute_reserved_job(&self, job: CronJob, run: CronRun) -> Result<()> {
        let ended = self.run_reserved_job(job.clone(), run.clone()).await;
        if let Err(e) = &ended {
            if let Err(e) = self.settle_after_error(&job, &run, &format!("{e:#}")).await {
                error!(
                    "Failed to close run {} of job '{}': {e:#}",
                    run.id, job.name
                );
            }
        }
        ended
    }

    /// Settle a fire that ended in an error before it was recorded, as a
    /// failure: a row left open blocks every later fire of the job, and a
    /// schedule left where it is fires the job again on the next poll.
    async fn settle_after_error(&self, job: &CronJob, run: &CronRun, error: &str) -> Result<()> {
        let scheduler = self.scheduler_for(&job.principal_id).await?;
        // A row with a task id belongs to `reconcile_running_runs`.
        let open = scheduler
            .list_running_runs()?
            .iter()
            .any(|r| r.id == run.id && r.output.is_none());
        if open {
            scheduler.finalize_run(&run.id, "failed", None, Some(error.to_string()))?;
        }
        let unrecorded = scheduler
            .get_job(&job.id)?
            .is_some_and(|now| now.run_count == job.run_count);
        if unrecorded {
            let now = Utc::now();
            let next_run = match &job.schedule {
                peko_cron::ScheduleKind::Every { every_ms } => {
                    peko_cron::calculate_next_interval_anchored(job.next_run, *every_ms, now)
                }
                // A schedule that cannot be read has no next time.
                _ => peko_cron::calculate_next_run(&job.schedule, now)
                    .unwrap_or_else(|_| peko_cron::tools::never_after(now)),
            };
            scheduler.update_job_after_run(&job.id, "failed", next_run)?;
        }
        Ok(())
    }

    async fn run_reserved_job(&self, job: CronJob, run: CronRun) -> Result<()> {
        info!("🔄 Executing job '{}' ({})", job.name, job.id);

        let run_id = run.id.clone();
        let started_at = run.started_at;

        let scheduler = self.scheduler_for(&job.principal_id).await?;
        // Taken before the run: a key saved while it ran is a change.
        let settings = self.model_settings(&job).await;

        let _ = self
            .observability
            .audit_with_caller(
                Some(&CallerContext::local().subject()),
                "cron.execute",
                Some(&job.principal_id.0),
                serde_json::json!({
                    "job_id": job.id,
                    "job_name": job.name,
                    "schedule": job.schedule.display(),
                    "principal": &job.principal_id.0,
                    "run_id": &run_id,
                }),
            )
            .await;

        // Issue #818: the first stage of genesis is the seed's bootstrap
        // commands. A failure ends the run here, before any model call;
        // `then = "finish"` ends genesis here too, with none.
        let mut model_unusable = None;
        let mut parked = false;
        let work = async {
            let bootstrap = self.run_bootstrap(&job).await;
            let result = match (&bootstrap, &job.action) {
                (BootstrapGate::Failed(why), _) => {
                    Ok(("failed".to_string(), None, Some(why.clone())))
                }
                (BootstrapGate::Finished(report), _) => {
                    Ok(("success".to_string(), Some(report.clone()), None))
                }
                (_, CronJobAction::Send { .. }) => self.run_send_job(&job).await.map(|run| {
                    model_unusable = run.model;
                    parked = run.parked;
                    (run.status, run.output, None)
                }),
                (_, CronJobAction::SpawnTool { .. }) => self.run_spawn_tool_job(&job).await,
            };
            (bootstrap, result)
        };
        // A crash is a failed run like any other: its row is closed and
        // the job keeps its schedule.
        let (bootstrap, result) = std::panic::AssertUnwindSafe(work)
            .catch_unwind()
            .await
            .unwrap_or_else(|panic| {
                let why = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied())
                    .unwrap_or("no message");
                (
                    BootstrapGate::None,
                    Err(anyhow::anyhow!("the run crashed: {why}")),
                )
            });
        let bootstrap_failed = matches!(bootstrap, BootstrapGate::Failed(_));
        let bootstrap_finished = matches!(bootstrap, BootstrapGate::Finished(_));

        let (mut status, output, error) = match result {
            Ok((s, o, e)) => (s, o, e),
            Err(e) => ("failed".to_string(), None, Some(e.to_string())),
        };
        // The job's previous work is still running: an `Agent` child that
        // outlived its run's timeout. Coalesce this fire with it instead of
        // counting a failure, which used to disable a healthy worker after
        // one slow provider call (peko-benchmark
        // `docs/RESPONSIBILITY_MASTER_RERUN2_MIMO_2026-10-20.md`).
        if status == "failed"
            && error
                .as_deref()
                .is_some_and(crate::session::ownership::is_run_active_message)
        {
            status = peko_cron::SKIPPED_STATUS.to_string();
        }
        // ADR-089 D6: a fire whose turn met a disruption (its model went
        // unreachable or out of quota, or the peko's limit was reached
        // mid-run) is deferred, not failed — waiting fixes it.
        // A failed bootstrap command is a failure whatever it printed.
        if status == "failed"
            && !bootstrap_failed
            && error.as_deref().is_some_and(|e| {
                crate::principal::run_failure::failure_kind(&anyhow::anyhow!(e.to_string()))
                    != crate::principal::run_failure::FAILED
            })
        {
            status = peko_cron::DEFERRED_STATUS.to_string();
        }

        // An `Agent` job calls the peko's model too. Any other tool's error
        // is its own, whatever it says, and so is a bootstrap command's.
        if status == "failed"
            && !bootstrap_failed
            && matches!(&job.action, CronJobAction::SpawnTool { tool_name, .. } if tool_name == "Agent")
        {
            model_unusable = error
                .as_deref()
                .and_then(crate::common::disruption::model_unusable);
            if model_unusable.is_some() {
                status = peko_cron::MODEL_UNUSABLE_STATUS.to_string();
            }
        }

        // Surface failures loudly — the run row and the `cron.result`
        // audit event below carry the detail; this WARN is what an
        // operator sees live in the daemon log (2026-09-06 live bug: a
        // failing `ChannelSend` spawn vanished with no trace).
        if status == peko_cron::SKIPPED_STATUS {
            info!(
                "⏭️  Cron job '{}' (run {}) skipped: its previous work is still in flight",
                job.name, run_id
            );
        } else if status == peko_cron::STOPPED_STATUS {
            info!(
                "⏹ Cron job '{}' (run {}) stopped by the owner",
                job.name, run_id
            );
        } else if status != "success" && status != "running" {
            warn!(
                "⚠️ Cron job '{}' (run {}) finished with status '{}': {}",
                job.name,
                run_id,
                status,
                error
                    .as_deref()
                    .or(output.as_deref())
                    .unwrap_or("<no detail>")
            );
        }

        let finished_at = Utc::now();
        if status == "running" {
            // The SpawnTool await outlived its wait budget without a
            // terminal task status: the run stays open until the
            // janitor reconciles the task's terminal state via
            // `finalize_run`. Attach the task id to the START row — a
            // second `record_run` with the same id appends a duplicate
            // row stuck on "running" forever (2026-08-07 field test, F3).
            scheduler.attach_run_output(&run_id, output.clone(), error.clone())?;
        } else {
            // Terminal outcome: close the start row in place.
            scheduler.finalize_run(&run_id, &status, output.clone(), error.clone())?;
        }

        // Interval jobs anchor to the *scheduled* `next_run`, not the
        // actual finish time — otherwise tick quantisation (up to one
        // poll interval) plus execution time accumulate into permanent
        // drift (60s job fired every ~75s; 2026-08-07 field test,
        // Finding 6). Other schedule kinds compute absolute times and
        // are immune.
        //
        // A successful run that finished on or past its next slot fires
        // once more right away, at the latest slot it missed. A failed
        // run, or one still running past its wait, resumes at the next
        // future slot, so failures keep their spacing.
        let catch_up_slot = match &job.schedule {
            peko_cron::ScheduleKind::Every { every_ms } if status == "success" => {
                peko_cron::interval_catch_up_slot(job.next_run, *every_ms, finished_at)
            }
            _ => None,
        };
        let next_run = match (&job.schedule, catch_up_slot) {
            (_, Some(slot)) => slot,
            (peko_cron::ScheduleKind::Every { every_ms }, None) => {
                peko_cron::calculate_next_interval_anchored(job.next_run, *every_ms, finished_at)
            }
            _ => peko_cron::calculate_next_run(&job.schedule, finished_at)?,
        };
        // A model that cannot be used is asked at most once an hour from
        // the point where the job would have been switched off.
        let hourly = || peko_cron::next_hourly_try(&job, next_run, started_at, finished_at);
        let tell_owner = match model_unusable {
            Some(_) => {
                if let Some(settings) = settings {
                    let key = (job.principal_id.clone(), job.id.clone());
                    self.refused_with.lock().await.insert(key, settings);
                }
                scheduler.record_model_unusable(&job.id, next_run, hourly()?)?
            }
            None => {
                // A fire an outage or a stop ended leaves the job waiting
                // for its model, and so on its hourly tries.
                let waits =
                    job.waits_for_model() && peko_cron::status_resets_failures(&status).is_none();
                let next_run = if waits { hourly()? } else { next_run };
                scheduler.update_job_after_run(&job.id, &status, next_run)?;
                false
            }
        };
        let next_run = match scheduler.get_job(&job.id)? {
            Some(updated) => updated.next_run,
            None => next_run,
        };
        // Count omitted interval slots, including execution overruns and late
        // admission; a caught-up slot is not omitted. This is not a count of
        // failed turns or missed observations.
        let skipped_slots = match &job.schedule {
            peko_cron::ScheduleKind::Every { every_ms } if *every_ms > 0 => Some(
                ((next_run - job.next_run).num_milliseconds().max(0) as u64 / every_ms)
                    .saturating_sub(1),
            ),
            _ => None,
        };
        let _ = self
            .observability
            .audit_with_caller(
                Some(&CallerContext::local().subject()),
                "cron.result",
                Some(&job.principal_id.0),
                serde_json::json!({
                    "job_id": job.id,
                    "job_name": job.name,
                    "run_id": run_id,
                    "status": &status,
                    "error": error,
                    "duration_ms": (finished_at - started_at).num_milliseconds(),
                    "scheduled_at": job.next_run,
                    "finished_at": (status != "running").then_some(finished_at),
                    "wait_finished_at": finished_at,
                    "next_run_at": next_run,
                    "skipped_interval_slots": skipped_slots,
                    "catch_up": catch_up_slot.is_some(),
                }),
            )
            .await;

        // Retry budget enforcement. `update_job_after_run` above bumped
        // `consecutive_failures` (or reset it on success); re-read the
        // job to inspect the updated counter and disable the job when
        // the budget is exhausted. `max_retries: None` means
        // `DEFAULT_MAX_RETRIES`.
        // A job whose model cannot be used is slowed down instead (above),
        // and a one-shot is deleted (below).
        if model_unusable.is_none()
            && !job.delete_after_run
            && peko_cron::status_resets_failures(&status) == Some(false)
        {
            if let Ok(Some(updated)) = scheduler.get_job(&job.id) {
                let budget = updated.retry_budget();
                if updated.consecutive_failures >= budget {
                    warn!(
                        "🚫 Disabling job '{}' after {} consecutive failures (max_retries={})",
                        updated.name, updated.consecutive_failures, budget
                    );
                    let _ = scheduler.set_job_enabled(&updated.id, false);
                    let _ = self
                        .observability
                        .audit_with_caller(
                            Some(&CallerContext::local().subject()),
                            "cron.disabled",
                            Some(&updated.principal_id.0),
                            serde_json::json!({
                                "job_id": updated.id,
                                "job_name": updated.name,
                                "consecutive_failures": updated.consecutive_failures,
                                "max_retries": budget,
                                "last_status": status,
                            }),
                        )
                        .await;
                }
            }
        }

        if let (true, Some(why)) = (tell_owner, model_unusable) {
            self.tell_model_unusable(&job, why).await;
        }

        // Sprint 7 Commit B: `DeliveryMode::Announce` side-effect retired.
        // The engine previously branched on `job.delivery` here, calling
        // `handle_delivery` → `send_announcement`, which only wrote an
        // unread JSON file to `{data_dir}/runtime/announcements/`. No
        // reader existed; the `--announce` CLI flag is gone, the
        // `CronJob.delivery` field is gone, and the engine's
        // announce-related helpers are deleted below.

        // One-shot reaping keys on the FIRE, not the run outcome:
        // "fired" is the lifecycle fact that retires a one-shot job;
        // the run's status belongs to history (preserved). Gating on
        // `status == "success"` left SpawnTool one-shots (which then
        // returned "running" immediately) parked on the 100-year
        // sentinel forever (2026-08-07 field test, F3).
        //
        // A fire whose model could not be used has not happened yet: the
        // job stays for its next try. So does a job that waited like that
        // and then met an outage, unless the parked turn goes on by itself.
        // Not once its turn got as far as sending a message, which another
        // try would send again. Genesis goes: boot arms it again.
        let unfinished = model_unusable.is_some()
            || (status == peko_cron::DEFERRED_STATUS
                && job.last_status.as_deref() == Some(peko_cron::MODEL_UNUSABLE_STATUS)
                && !parked);
        if job.delete_after_run
            && (!unfinished
                || job.id == crate::principal::genesis::GENESIS_JOB_ID
                || self.fire_sent_a_message(&job, started_at).await)
        {
            info!(
                "🗑️  Deleting one-shot job '{}' after run (status: {})",
                job.name, status
            );
            scheduler.delete_job(&job.id)?;
        }

        // Finalize history and retire the one-shot before handing cadence
        // to the principal. A crash before this stamp is recoverable from
        // history; an organized principal cannot retain a due genesis job.
        // A first turn the owner stopped is over too (ADR-104 D5): it is
        // not run again at the next boot.
        if (status == "success" || status == peko_cron::STOPPED_STATUS)
            && job.id == crate::principal::genesis::GENESIS_JOB_ID
            && job.origin_session.is_none()
            && matches!(job.action, CronJobAction::Send { .. })
        {
            if let Some(manager) = &self.principal_manager {
                if let Some(principal) = resolve_principal(manager, &job.principal_id).await {
                    let name = principal.name().await;
                    // ADR-106: the creator's setup steps run next, in a
                    // turn of their own. Scheduled before `organized` is
                    // stamped, so whoever waits on that stamp finds the
                    // job. Not after a first turn the owner stopped:
                    // they start setup themselves (`peko setup`). Nor
                    // after bootstrap commands that end genesis (issue
                    // #818): both would call a model.
                    if status == "success" && !bootstrap_finished {
                        let config = principal.config.read().await.clone();
                        // Issue #777: with no setup steps, the first
                        // turns end here, and the peko says hello.
                        if crate::principal::genesis::first_turns_end_with_genesis(&config) {
                            self.seed_welcome(&name, &config);
                        }
                        match crate::principal::setup_status::start(
                            &scheduler,
                            &config,
                            &principal.workspace_path,
                            &crate::principal::setup_status::local_root(
                                &principal.memory.sessions_dir(),
                            ),
                        ) {
                            Ok(true) => info!("🧰 Scheduled the setup turn for '{name}'"),
                            Ok(false) => {}
                            Err(e) => {
                                warn!("could not schedule the setup turn for '{name}': {e:#}")
                            }
                        }
                    }
                    manager
                        .persist_boot_state(&name, crate::principal::config::BootState::Organized)
                        .await?;
                }
            }
        }

        // Issue #777: the setup turn ends a new peko's first turns; it
        // says hello once that is done. Seeded once ever, so a later
        // `peko setup` run says nothing.
        if status == "success"
            && job.id == crate::principal::genesis::SETUP_JOB_ID
            && job.origin_session.is_none()
        {
            if let Some(manager) = &self.principal_manager {
                if let Some(principal) = resolve_principal(manager, &job.principal_id).await {
                    let name = principal.name().await;
                    let config = principal.config.read().await.clone();
                    self.seed_welcome(&name, &config);
                }
            }
        }

        // ADR-086: a peer post that arrived during this keepalive turn.
        self.apply_pending_nudge(&job).await;

        info!("✅ Job '{}' completed with status: {}", job.name, status);
        Ok(())
    }

    // ------------------------------------------------------------------
    // Principal execution — Send path (CLI cron)
    // ------------------------------------------------------------------

    /// Run a [`CronJobAction::Send`] job by firing its message into the
    /// principal's TRUNK session `root:self` via
    /// [`PrincipalManager::receive_trunk`]. Equivalent to a deferred
    /// self-turn from the daemon.
    ///
    /// Phase 7 (sprint 2, 2026-08-17): the trunk is the DEFAULT (and
    /// only) destination — `target: None` and `target = "trunk"` are
    /// the same route; the per-owner `root:cron:{owner}` session is
    /// retired.
    ///
    /// **Cron is silent to the user.** The agent (the trunk) is the
    /// active entry point for any user-facing message — it talks back
    /// via `ChannelSend`. The cron engine does NOT cross-post the
    /// agent's reply into the owner's standing peer child or the
    /// user's DM channel: doing so duplicates the agent's `ChannelSend`
    /// and reads as either noise (when the agent already replied) or a
    /// fake reply (when the agent failed). The agent is responsible
    /// for communication; the cron engine's only audit trail is the
    /// `CronRun` history (operator-facing, via `peko cron history`),
    /// and the trunk session JSONL (engine context). A cron turn is not
    /// activity for `Idle` schedules: those count only people talking
    /// to the principal (`peko_cron::idle`).
    async fn run_send_job(&self, job: &CronJob) -> Result<SendRun> {
        let Some(pm) = self.principal_manager.as_ref() else {
            return Ok(SendRun::ended(
                "failed",
                "PrincipalManager not available".to_string(),
            ));
        };

        let principal = resolve_principal(pm, &job.principal_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("Peko '{}' not loaded", job.principal_id.0))?;

        // Validate the target. `None` (default) and "trunk" are the
        // same destination since Phase 7; the DTO deserializer and
        // `CronScheduler::add_job` both reject unknown targets, but a
        // struct-literal construction could still slip one through —
        // fail loudly rather than misroute.
        match &job.action {
            CronJobAction::Send { target, .. } => match target.as_deref() {
                None | Some(peko_cron::tools::SEND_TARGET_TRUNK) => {}
                Some(other) => {
                    return Ok(SendRun::ended(
                        "failed",
                        format!(
                            "invalid cron Send target '{other}': only \"{}\" is supported",
                            peko_cron::tools::SEND_TARGET_TRUNK
                        ),
                    ));
                }
            },
            // The dispatch in `execute_job` only routes Send here.
            _ => {}
        }

        // 2026-09-08: a `Send` job created from a live non-trunk
        // session (e.g. `/user-bob`) fires INTO that session — "remind
        // me" reaches the creating conversation, and the reply posts
        // to the peer's DM channel (the same projection the peer
        // ingress driver performs). Trunk-origin and legacy jobs keep
        // the trunk route.
        let trunk_key = crate::principal::routers::root::trunk_session_id();
        let origin = self
            .resolve_origin_session(&principal, job, &trunk_key)
            .await;
        // Issue #777: the welcome is the peko's first message to its owner,
        // so it runs in their direct conversation, opened here if the owner
        // has not written yet; the reply is posted there.
        let origin = if job.id == crate::principal::genesis::WELCOME_JOB_ID && origin == trunk_key {
            let owner = principal.config.read().await.owner.clone();
            match pm.ensure_peer_child_ingress(&principal, &owner).await {
                Ok(ingress) => ingress.child_id,
                // It opens only with a model that resolves.
                Err(e) => {
                    return Ok(SendRun::turn_failed(
                        &e.to_string(),
                        format!("could not open the conversation with the owner: {e}"),
                    ))
                }
            }
        } else if job.id == crate::principal::genesis::ROUND_JOB_ID {
            // Never in the trunk: what a round reads stays out of its history.
            match crate::principal::default_nodes::ensure_round_session(&principal).await {
                Ok(session) => session,
                Err(e) => {
                    return Ok(SendRun::ended(
                        "failed",
                        format!("could not open the session for rounds: {e:#}"),
                    ))
                }
            }
        } else {
            origin
        };
        let look = if job.id == crate::principal::genesis::ROUND_JOB_ID {
            Some(self.look(pm, &principal, &origin).await)
        } else {
            None
        };
        // Someone may be talking with the peko there: the fire waits for
        // that turn to end, and what is written meanwhile waits for it.
        let mut claim = if origin == trunk_key {
            None
        } else {
            Some(claim_session(pm, &principal, &origin).await)
        };
        let model = match &job.action {
            CronJobAction::Send { model, .. } => model.clone(),
            _ => None,
        };
        let mut message = if crate::principal::genesis::carries_memory_brief(job) {
            crate::principal::genesis::memory_maintenance_brief_in(
                &*principal.config.read().await,
                &principal.workspace_path,
            )
        } else {
            crate::principal::genesis::fire_message(job, &*principal.config.read().await)
        };
        if let Some(section) = look.as_ref().and_then(|look| look.section.as_deref()) {
            message.push_str("\n\n");
            message.push_str(section);
        }
        // A one-shot the peko made may have waited days for its model. One
        // refused only when it was fired by hand early keeps its time.
        if let (peko_cron::ScheduleKind::At { at }, true, Some(_)) =
            (&job.schedule, job.waits_for_model(), &job.origin_session)
        {
            if DateTime::parse_from_rfc3339(at).is_ok_and(|due| job.next_run > due) {
                message.push_str(&format!(
                    "\n\n(This was due at {at}. Your model could not be used until now.)"
                ));
            }
        }
        // ADR-078 D5: the job fires as its creator, re-entered into the
        // session it lands in.
        let channels = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port());
        // An owner who wrote first is already talking with the peko: a
        // hello then lands in the middle of their conversation, and reads as
        // the answer to whatever they asked last.
        let mut hello_to = None;
        if job.id == crate::principal::genesis::WELCOME_JOB_ID {
            let (owner, setup) = {
                let config = principal.config.read().await;
                (
                    config.owner.clone(),
                    !crate::principal::genesis::first_turns_end_with_genesis(&config),
                )
            };
            let talking = match &channels {
                Some(port) => messages_from(port, &principal.id, &owner).await > 0,
                None => false,
            };
            if talking && !setup {
                // What they wrote while the session was held is queued
                // behind it, with nobody else left to look.
                if let (Some(SessionClaim::Permit(permit)), Some(port), Ok(turns)) =
                    (claim, channels, pm.peer_child_turns_for(&principal).await)
                {
                    super::session_leftovers::settle_in_background(
                        turns,
                        pm.shared_inbox_registry(),
                        port,
                        principal.id.clone(),
                        origin,
                        permit,
                    )
                    .await;
                }
                return Ok(SendRun::ended("success", NO_WELCOME.to_string()));
            }
            if talking {
                // A failed setup step may still be news to them.
                message = crate::principal::genesis::late_welcome_brief();
            } else if !setup {
                hello_to = Some(owner);
            }
        }
        // The nightly pass: when the last one ran, and `kb/MEMORY.md` as
        // this one starts (ADR-136 D2 marks what the pass adds).
        let memory_pass = if crate::principal::genesis::carries_memory_brief(job) {
            let since = self
                .scheduler_for(&job.principal_id)
                .await
                .ok()
                .and_then(|s| s.get_run_history(&job.id, 10).ok())
                .and_then(|runs| {
                    runs.into_iter()
                        .find(|r| r.status == "success")
                        .map(|r| r.started_at)
                })
                .unwrap_or_else(|| chrono::Utc::now() - chrono::Duration::days(1));
            let before = tokio::fs::read_to_string(
                principal
                    .workspace_path
                    .join(crate::security::memory_gate::HOT_MEMORY),
            )
            .await
            .unwrap_or_default();
            Some((since, before))
        } else {
            None
        };
        // ADR-126 D4: the nightly pass is handed the owner's reactions on
        // the peko's posts since the last pass.
        if let Some((since, _)) = &memory_pass {
            if let Some(port) = &channels {
                let since = *since;
                let owner = principal.config.read().await.owner.clone();
                if let Some(brief) = crate::principal::reactions_prompt::owner_reactions_brief(
                    port,
                    &principal.id,
                    &owner,
                    since,
                )
                .await
                {
                    message.push_str("\n\n");
                    message.push_str(&brief);
                }
            }
        }
        let acting_for =
            match crate::principal::trust::cron_job_stamp(&principal, channels, job, &origin).await
            {
                Ok(stamp) => stamp,
                Err(reason) => return Ok(SendRun::ended("failed", reason)),
            };
        if origin == trunk_key && job.id == crate::principal::genesis::KEEPALIVE_JOB_ID {
            return Ok(self
                .run_keepalive(pm, &principal, job, message, model, acting_for)
                .await);
        }
        while let Some(held) = claim.take() {
            // In a conversation, the reply is what the people there
            // read, so the turn has to know that.
            let conversation_message = conversation_fire_message(job, &message);
            match self
                .drive_session_turn(
                    pm,
                    &principal,
                    &origin,
                    held,
                    message.clone(),
                    conversation_message,
                    model.clone(),
                    acting_for.clone(),
                    hello_to.as_ref(),
                )
                .await
            {
                // A run that takes no permit (a group's turn) started
                // between the claim and the turn: wait for that one too.
                Ok(Err(e)) if crate::session::ownership::is_run_active_message(&e) => {
                    tokio::time::sleep(SESSION_BUSY_POLL).await;
                    claim = Some(claim_session(pm, &principal, &origin).await);
                }
                Ok(Ok(final_text)) => {
                    if let Some(look) = &look {
                        look.seen();
                    }
                    return Ok(SendRun::ended("success", final_text));
                }
                Ok(Err(e)) => {
                    return Ok(SendRun::turn_failed_in(
                        &principal,
                        &origin,
                        &e,
                        format!("origin-session turn error: {e}"),
                    ))
                }
                // The trunk refuses a turn that belongs to a conversation,
                // and its refusal would hide why this one could not start.
                Err(e)
                    if look.is_some()
                        || acting_for.compartment != peko_tools_core::Compartment::Internal =>
                {
                    return Ok(SendRun::turn_failed(
                        &e,
                        format!("origin-session turn error: {e}"),
                    ))
                }
                Err(e) => {
                    warn!(
                        job = %job.id,
                        "cron Send: cannot build origin-session driver ({e}); falling back to trunk"
                    );
                }
            }
        }

        let result = pm
            .receive_trunk(principal.id.clone(), message, model.clone(), acting_for)
            .await;
        // ADR-104 D5: the owner stopped this turn. Whatever the loop
        // returned on its way out, the fire is recorded as stopped.
        if principal.main_run.take_stopped() {
            return Ok(SendRun::ended(
                peko_cron::STOPPED_STATUS,
                "Stopped by the owner.".to_string(),
            ));
        }
        match result {
            Ok(response) => {
                // ADR-136 D2: the tidy-up runs after a pass that succeeded.
                // Its own failure is logged and never fails the pass.
                if let Some((since, before)) = memory_pass {
                    let dispatcher = self.tooling.upgrade().map(|core| core.dispatcher().clone());
                    match crate::principal::memory_tidy::run(
                        pm,
                        &principal,
                        model.as_deref(),
                        &before,
                        since,
                        dispatcher.as_ref(),
                    )
                    .await
                    {
                        Ok(outcome) => info!(
                            principal = %principal.id.0,
                            applied = outcome.applied,
                            skipped = outcome.skipped.len(),
                            archived = outcome.archived,
                            filed = outcome.filed,
                            note = outcome.note.as_deref().unwrap_or(""),
                            "memory tidy-up"
                        ),
                        Err(e) => {
                            warn!(principal = %principal.id.0, "memory tidy-up failed: {e:#}")
                        }
                    }
                }
                Ok(SendRun::ended("success", response.content))
            }
            Err(e) => Ok(SendRun::turn_failed_in(
                &principal,
                &trunk_key,
                &e.to_string(),
                format!("Scheduled turn failed: {e}"),
            )),
        }
    }

    /// Drive one turn in a non-trunk session of the principal and post
    /// its reply to the session's conversation channel, if it has one.
    /// `conversation_message` is what the turn is told when it does,
    /// else `message`. The outer `Err` means no driver could be built.
    ///
    /// `claim` is held until the turn is done, so a message sent meanwhile
    /// is queued for it instead of starting a turn of its own, which would
    /// be refused. What the turn did not take in is answered right after
    /// it, in the background, before the claim is let go.
    ///
    /// `hello_to` says the turn only greets that person: when they wrote
    /// meanwhile, its reply is not posted.
    #[allow(clippy::too_many_arguments)]
    async fn drive_session_turn(
        &self,
        pm: &Arc<PrincipalManager>,
        principal: &Arc<crate::principal::Principal>,
        session: &str,
        claim: SessionClaim,
        message: String,
        conversation_message: String,
        model: Option<String>,
        acting_for: peko_tools_core::ActingFor,
        hello_to: Option<&peko_subject::ActorRef>,
    ) -> std::result::Result<std::result::Result<String, String>, String> {
        let Some(resolver) = pm.llm_resolver() else {
            return Ok(Err(
                "no LLM resolver bound; cannot drive origin session".to_string()
            ));
        };
        let turns = crate::principal::child_turns::PeerChildTurns::build(
            principal,
            &resolver,
            Arc::clone(&self.observability),
            Some(pm.shared_inbox_registry()),
            pm.tooling(),
        )
        .await
        .map_err(|e| format!("{e:#}"))?
        // A visitor's budget holds the turns a schedule starts for them too.
        .with_channel_port(
            self.tooling
                .upgrade()
                .and_then(|core| core.services().channel_port()),
        )
        .with_usage_log(Some(Arc::clone(pm.usage_log())));
        use crate::agents::subagent_executor::PeerTurnSurface as _;
        // PeerChildTurns' own executor deliberately carries no peer
        // surface (the ingress driver posts replies itself), so the
        // reply is delivered here: the same DM projection, once.
        let surface = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port())
            .map(|port| {
                crate::principal::child_turns::PeerTurnSurfaceImpl::new(
                    Arc::clone(turns.session_manager()),
                    port,
                    principal.id.clone(),
                )
            });
        let channel = match &surface {
            Some(surface) => surface.conversation_channel(session).await,
            None => None,
        };
        let turn_message = match &channel {
            Some(_) => conversation_message,
            None => message,
        };
        // Another run of this peko (its owner's DM turn, say) may post in
        // the same conversation while this turn writes its reply.
        let port = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port());
        let id = channel.as_deref().and_then(peko_channel::ChannelId::parse);
        let watched = port.as_ref().zip(id.as_ref());
        let sink: crate::agents::subagent_executor::AgenticEventSink = Arc::new(|_| {});
        let reply_owner = crate::security::memory_gate::writes_for_owner(&acting_for);
        let mut outcome = turns
            .drive_conversation_turn(
                watched,
                session,
                &turn_message,
                Vec::new(),
                sink,
                None,
                model,
                acting_for,
            )
            .await;
        // A message the turn took in is answered by its reply, so the hello
        // is dropped only while all the person wrote still waits: the
        // settling below answers that. Counted in this order, one that
        // arrives in between keeps the reply.
        let unread = match (hello_to, &port) {
            (Some(person), Some(port)) => {
                let waiting = match pm.shared_inbox_registry().peek_inbox(session).await {
                    Some(inbox) => inbox.peer_messages_waiting().await,
                    None => 0,
                };
                waiting > 0 && waiting >= messages_from(port, &principal.id, person).await
            }
            _ => false,
        };
        if let (true, Ok(outcome)) = (unread, &mut outcome) {
            outcome.final_text = NO_WELCOME.to_string();
        } else if let (Ok(outcome), Some(surface), Some(channel)) = (&outcome, &surface, &channel) {
            // ADR-134 D9: the reply says whom this turn acted for.
            let acted_for = Some(if reply_owner { "owner" } else { "visitor" }.to_string());
            crate::principal::peer_dm::REPLY_ACTED_FOR
                .scope(acted_for, surface.post_reply(channel, &outcome.final_text))
                .await;
        }
        // What was written meanwhile. In a group (no permit) the channel's
        // responder answers it. In the background: a long answer is not
        // part of this fire, and must not keep a one-shot open, to be run
        // again if the engine restarts meanwhile.
        if let (SessionClaim::Permit(permit), Some(port)) = (claim, port) {
            super::session_leftovers::settle_in_background(
                Arc::new(turns),
                pm.shared_inbox_registry(),
                port,
                principal.id.clone(),
                session.to_string(),
                permit,
            )
            .await;
        }
        Ok(outcome
            .map(|outcome| outcome.final_text)
            .map_err(|e| e.to_string()))
    }

    /// ADR-096: a keepalive fire. Other pekos' posts are answered where
    /// they arrived: one turn in each conversation where they wait
    /// (oldest first, at most [`MAX_CONVERSATIONS_PER_FIRE`]), acting
    /// for whoever wrote them (D1). The trunk's own turn, acting for the
    /// owner, runs only when something of its own waits: plans,
    /// check-ins, failed jobs, the hourly floor, or a fire that is not
    /// attention-gated. The fire succeeds when any of its turns did.
    async fn run_keepalive(
        &self,
        pm: &Arc<PrincipalManager>,
        principal: &Arc<crate::principal::Principal>,
        job: &CronJob,
        message: String,
        model: Option<String>,
        acting_for: peko_tools_core::ActingFor,
    ) -> SendRun {
        let trunk = crate::principal::routers::root::trunk_session_id();
        let channels = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port());
        let conversations = match &channels {
            Some(port) => {
                crate::principal::channel_digest::waiting_conversations(port, principal).await
            }
            None => Vec::new(),
        };
        let mut lines = Vec::new();
        let mut succeeded = 0usize;
        // What the fire's failures ask for: the model's settings first,
        // since nothing else can go well before they are fixed.
        let mut failed: Option<TurnFailure> = None;
        for conversation in conversations.iter().take(MAX_CONVERSATIONS_PER_FIRE) {
            let channel = &conversation.channel;
            let outcome = self
                .keepalive_conversation_turn(pm, principal, job, conversation, model.clone())
                .await;
            match outcome {
                Ok(()) => {
                    succeeded += 1;
                    lines.push(format!("#{channel}: answered in its conversation"));
                }
                Err(e) => {
                    failed = failed.max(Some(TurnFailure::of(&e)));
                    warn!(job = %job.id, "keepalive turn in #{channel} failed: {e}");
                    lines.push(format!("#{channel}: {e}"));
                }
            }
        }
        if conversations.len() > MAX_CONVERSATIONS_PER_FIRE {
            lines.push(format!(
                "{} more conversation(s) wait for the next fire",
                conversations.len() - MAX_CONVERSATIONS_PER_FIRE
            ));
        }

        let trunk_due = conversations.is_empty()
            || crate::principal::genesis::fire_when(job) != peko_cron::FireWhen::Attention
            || !crate::principal::quiet_tick::may_stay_quiet(job, Utc::now())
            || {
                let jobs = match self.scheduler_for(&job.principal_id).await {
                    Ok(scheduler) => scheduler.list_jobs(true).unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                !crate::principal::quiet_tick::what_waits(
                    principal,
                    channels.clone(),
                    job,
                    &trunk,
                    acting_for.is_owner(),
                    &jobs,
                )
                .await
                .is_empty()
            };
        // ADR-157: what the peko's saved searches found rides this turn's
        // message, all of it at once, and waits no longer.
        let message = if trunk_due
            && acting_for.is_owner()
            && job.id == crate::principal::genesis::KEEPALIVE_JOB_ID
        {
            match crate::principal::hub_matches::MatchBook::of(principal).take() {
                Some(held) => format!(
                    "{message}\n\n{}",
                    crate::principal::hub_matches::turn_section(&held)
                ),
                None => message,
            }
        } else {
            message
        };
        // What changed since root last looked, where no rounds look for it.
        // The mark moves only once a turn read it.
        let look = if trunk_due
            && acting_for.is_owner()
            && job.id == crate::principal::genesis::KEEPALIVE_JOB_ID
            && !self.has_rounds(&job.principal_id).await
        {
            Some(self.look(pm, principal, &trunk).await)
        } else {
            None
        };
        let message = match look.as_ref().and_then(|look| look.section.as_deref()) {
            Some(section) => format!("{message}\n\n{section}"),
            None => message,
        };
        if trunk_due {
            match pm
                .receive_trunk(principal.id.clone(), message, model, acting_for)
                .await
            {
                Ok(response) => {
                    if let Some(look) = &look {
                        look.seen();
                    }
                    succeeded += 1;
                    lines.push(response.content);
                }
                Err(e) => {
                    failed = failed.max(Some(TurnFailure::of(&e.to_string())));
                    lines.push(format!("Scheduled turn failed: {e}"));
                }
            }
        }
        let failure = failed.filter(|_| succeeded == 0);
        SendRun {
            model: failure.and_then(TurnFailure::model),
            ..SendRun::ended(
                failure.map_or("success", TurnFailure::status),
                lines.join("\n"),
            )
        }
    }

    /// Whether a turn of the fire of `job` that started at `since` sent a
    /// message itself; a reaction is none. The final text of a turn that
    /// failed is not posted.
    async fn fire_sent_a_message(&self, job: &CronJob, since: DateTime<Utc>) -> bool {
        let Some(pm) = self.principal_manager.as_ref() else {
            return false;
        };
        let Some(principal) = resolve_principal(pm, &job.principal_id).await else {
            return false;
        };
        let ledger = crate::security::ledger::dir_for_sessions(&principal.memory.sessions_dir());
        let calls = tokio::task::spawn_blocking(move || {
            crate::security::ledger::read::load_calls(&ledger, Some(since.date_naive()))
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|calls| calls);
        match calls {
            Ok(calls) => calls.iter().any(|call| {
                call.tool() == Some("ChannelSend")
                    && call.outcome() == Some("ok")
                    && call
                        .start
                        .as_ref()
                        .is_some_and(|start| start["params"]["react"].is_null())
                    && call.started_at().is_some_and(|at| at >= since)
                    && call.stamp().is_some_and(|stamp| {
                        matches!(stamp.origin,
                            peko_tools_core::Origin::Cron { job_id } if job_id == job.id)
                    })
            }),
            Err(e) => {
                warn!(job = %job.id, "could not read what the fire sent: {e:#}");
                false
            }
        }
    }

    /// Tell the peko's owner, in their own conversation with it, that its
    /// model cannot be used and its jobs are slowed down, or that one job
    /// cannot use the model it is set to. Once per spell
    /// (`CronScheduler::record_model_unusable`). The conversation is opened
    /// if they have not written yet: a new peko may start with a bad key.
    async fn tell_model_unusable(&self, job: &CronJob, why: ModelUnusable) {
        use crate::principal::messenger::PeerMessenger as _;
        let Some(pm) = self.principal_manager.as_ref() else {
            return;
        };
        let Some(principal) = resolve_principal(pm, &job.principal_id).await else {
            return;
        };
        let peko = principal.name().await;
        let reason = match why {
            ModelUnusable::KeyRefused => "the provider refused the key",
            ModelUnusable::NoKey => "there is no key for it",
            ModelUnusable::NoModel => {
                "the model isn't set up here, or its provider doesn't have it"
            }
        };
        let mark =
            peko_protocol::channel::Notice::new(peko_protocol::channel::NOTICE_MODEL_UNUSABLE)
                .with("reason", why.as_str());
        // A job with a model of its own says nothing about the peko's.
        let (note, mark) = if job.own_model().is_some() {
            let name = shown_job_name(job);
            let note = format!(
                "{peko}'s scheduled job \"{name}\" can't use the model it is set to: {reason}. \
                 Until that is fixed, it tries about once an hour. Save a working key or ask \
                 {peko} to give the job another model, and it starts again on its own."
            );
            (note, mark.with("job", name))
        } else {
            let note = format!(
                "{peko} can't use its model: {reason}. Until that is fixed, its scheduled jobs \
                 try about once an hour. Save a working key or choose another model, and they \
                 start again on their own."
            );
            (note, mark)
        };
        let mark = mark.with("peko", peko);
        let owner = principal.config.read().await.owner.clone();
        let messenger = crate::principal::messenger::PrincipalPeerMessenger::new(Arc::clone(pm));
        let tell = || {
            messenger.deliver_note(
                &principal.id.0,
                &owner,
                &note,
                None,
                peko_session::events::MessageSource::Agent,
                Some("scheduled jobs"),
            )
        };
        let told = async {
            if tell().await? {
                return Ok(true);
            }
            // Opening a conversation needs a model that resolves, so a
            // peko that never had one cannot, and only the log says it.
            pm.ensure_peer_child_ingress(&principal, &owner)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            tell().await
        };
        match crate::principal::peer_dm::RUNTIME_NOTICE
            .scope(Some(mark), told)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                warn!(job = %job.id, "no owner conversation to say the model is unusable in");
            }
            Err(e) => {
                warn!(job = %job.id, "could not tell the owner the model is unusable: {e:#}");
            }
        }
    }

    /// One conversation's keepalive turn (ADR-096 D1): in the channel's
    /// bound session (provisioned again for a DM whose session is gone),
    /// stamped by entering the job's driver into that conversation, which
    /// caps it to whoever wrote there. The posts it ran for are then
    /// handled (D3).
    async fn keepalive_conversation_turn(
        &self,
        pm: &Arc<PrincipalManager>,
        principal: &Arc<crate::principal::Principal>,
        job: &CronJob,
        conversation: &crate::principal::channel_digest::WaitingConversation,
        model: Option<String>,
    ) -> std::result::Result<(), String> {
        let session = match (&conversation.session, &conversation.counterpart) {
            (Some(session), _) => session.clone(),
            (None, Some(peer)) => {
                pm.ensure_peer_child_ingress(principal, peer)
                    .await
                    .map_err(|e| format!("cannot provision its conversation: {e}"))?
                    .child_id
            }
            (None, None) => return Err("no conversation is bound to it".to_string()),
        };
        let channels = self
            .tooling
            .upgrade()
            .and_then(|core| core.services().channel_port());
        // A keepalive has other conversations to get to: a busy one keeps
        // its posts waiting for the next fire.
        let claim = try_claim_session(pm, principal, &session)
            .await
            .ok_or_else(|| crate::session::ownership::err_run_active(&session).to_string())?;
        let mut stamp =
            crate::principal::trust::cron_job_stamp(principal, channels.clone(), job, &session)
                .await?;
        // ADR-134 D2 rule 4: a check-in with nothing else waiting acts for
        // whoever's turn claimed the item, re-derived like a job's creator.
        if conversation.waiting.is_empty() {
            let claims = crate::principal::board_stamps::path_in_sessions_parent(
                &principal.memory.sessions_dir(),
            );
            if let Some(claimed) = conversation.check_ins.iter().find_map(|key| {
                crate::principal::board_stamps::for_check_in(
                    &claims,
                    conversation.channel.as_str(),
                    key,
                )
            }) {
                stamp = reentered(principal, channels.clone(), &claimed, stamp, job).await;
            }
        }
        // What was promised has a turn to itself, for whoever's turn
        // promised it; what others were promised waits for the next fire.
        let mut follow_ups = Vec::new();
        if conversation.waiting.is_empty() && conversation.check_ins.is_empty() {
            let kept = crate::principal::board_stamps::path_in_sessions_parent(
                &principal.memory.sessions_dir(),
            );
            let mut promised = conversation.follow_ups.iter().map(|todo| {
                let whose =
                    crate::principal::board_stamps::for_check_in(&kept, &session, &todo.task_id);
                (todo.clone(), whose)
            });
            if let Some((first, whose)) = promised.next() {
                let same = |other: &Option<peko_tools_core::ActingFor>| {
                    let key = |s: &peko_tools_core::ActingFor| {
                        (s.actor.clone(), s.trust, s.origin_actor.clone())
                    };
                    other.as_ref().map(key) == whose.as_ref().map(key)
                };
                follow_ups.push(first);
                follow_ups.extend(promised.filter(|(_, w)| same(w)).map(|(todo, _)| todo));
                if let Some(whose) = &whose {
                    stamp = reentered(principal, channels.clone(), whose, stamp, job).await;
                }
            }
        }
        // ADR-134 D9: a peko's waiting post that does not say it was
        // written for its owner brings a visitor origin.
        if let Some(port) = &channels {
            if waiting_origin(port, &conversation.channel, &conversation.waiting).await {
                stamp.origin_actor = Some("visitor".into());
            }
        }
        // A conversation turn never acts for the owner's whole tree.
        if stamp.compartment == peko_tools_core::Compartment::Internal {
            return Err(format!(
                "session {session} is not in a conversation compartment; not running it"
            ));
        }
        let message = crate::principal::genesis::keepalive_conversation_message_for(
            !conversation.waiting.is_empty(),
            conversation.check_ins.len(),
            &follow_ups,
        );
        let ran = self
            .drive_session_turn(
                pm,
                principal,
                &session,
                claim,
                message.clone(),
                message,
                model,
                stamp,
                None,
            )
            .await?;
        // Its budget spent, or its model away: the turn is kept and goes on
        // by itself, so the promise is not called up a second time.
        if !follow_ups.is_empty() && (ran.is_ok() || principal.parking.get(&session).is_some()) {
            let todos = peko_session::TodoStorage::new(principal.memory.sessions_dir().clone());
            if let Err(e) = todos.checked(&session, &follow_ups).await {
                warn!("follow-ups in {session} not marked as come back to: {e}");
            }
        }
        ran?;
        if let Some(port) = &channels {
            crate::principal::channel_digest::settle_waiting(
                port,
                principal,
                &conversation.channel,
                &session,
                &conversation.waiting,
            )
            .await;
            // ADR-101 D6: a check-in fires once, answered or not.
            crate::principal::board_prompt::record_fired(
                port,
                &conversation.channel,
                &principal.id,
                &conversation.check_ins,
            )
            .await;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Async execution — SpawnTool path (agent cron)
    // ------------------------------------------------------------------

    /// Run a [`CronJobAction::SpawnTool`] job by handing it to the
    /// cron engine's `AsyncExecutor`. The executor:
    /// 1. resolves the tool instance via the daemon's `ToolingRuntime`,
    /// 2. records an `AsyncTask` entry attributed to the principal's
    ///    trunk session (so `Async action output`/`Async action status`/`Async action stop`
    ///    remain scoped to that root), and
    /// 3. on completion, posts a `SteeringMessage` into the principal's
    ///    trunk inbox (`root:self`) when `wake_on_completion=true`
    ///    (Phase 3b — see below).
    ///
    /// The engine then AWAITS the task's terminal status — bounded by
    /// the executor's own `timeout_secs` enforcement, so the wait
    /// cannot hang — and returns the real outcome (`("success",
    /// Some(output), None)` / `("failed", None, Some(error))` / … via
    /// [`map_async_status`]) so the `CronRun` history and the
    /// `cron.result` audit event record what actually happened
    /// (2026-09-06 live bug: the fire-and-forget "running" placeholder
    /// let a failing `ChannelSend` spawn vanish with no trace).
    /// Awaiting is safe for the scheduler: `execute_job` runs detached
    /// in its own `tokio::spawn` per job. If the wait outlives its
    /// budget without a terminal status, the run stays open as
    /// "running" with the task id attached and the janitor's
    /// `reconcile_running_runs` closes it later.
    async fn run_spawn_tool_job(
        &self,
        job: &CronJob,
    ) -> Result<(String, Option<String>, Option<String>)> {
        let CronJobAction::SpawnTool {
            tool_name,
            tool_params,
            wake_on_completion,
            timeout_secs,
            ..
        } = &job.action
        else {
            // Defensive: the dispatch in `execute_job` only routes
            // SpawnTool actions here. Anything else is a bug.
            return Ok((
                "failed".to_string(),
                None,
                Some("run_spawn_tool_job called with non-SpawnTool action".to_string()),
            ));
        };

        let core = match self.tooling.upgrade() {
            Some(c) => c,
            None => {
                return Ok((
                    "failed".to_string(),
                    None,
                    Some("ToolingRuntime dropped; cannot resolve tool".to_string()),
                ));
            }
        };

        // The executor's inbox key is the principal's TRUNK session id
        // (`root:self`) so completion events and steer messages reach
        // the principal's own root — Phase 3b (2026-08-15). Pre-3b this
        // was the owner's conversational root (`root:{owner}`), which
        // gave one PEKO two "roots": cron Send with target="trunk" fired
        // into `root:self` while SpawnTool wakes landed in the owner's
        // human-facing thread. PEKO.md §K requires both to target the
        // principal's root; the trunk is that root. The steer machinery
        // is purely session-keyed (`InboxRegistry::get_or_create`
        // creates the inbox on demand), so this is a key change only:
        // when no trunk run is live the message waits in the registry
        // and the trunk's next turn drains it at iteration start —
        // identical semantics to the old key with no active run.
        let trunk_session_key = crate::principal::routers::root::trunk_session_id();

        let Some(pm) = self.principal_manager.as_ref() else {
            return Ok((
                "failed".to_string(),
                None,
                Some("PrincipalManager not available".to_string()),
            ));
        };
        let principal = match resolve_principal(pm, &job.principal_id).await {
            Some(p) => p,
            None => {
                return Ok((
                    "failed".to_string(),
                    None,
                    Some(format!("Peko '{}' not loaded", job.principal_id.0)),
                ));
            }
        };
        // 2026-09-08: the job's caller context is its ORIGIN session
        // (the conversation that created it) when that session is still
        // live — relative `Agent` paths resolve against it, the run
        // attributes to it, and the audit trail shows which
        // conversation owns the job. Falls back to the trunk for legacy
        // jobs and for origin sessions that have been archived/removed.
        let caller_session_key = self
            .resolve_origin_session(&principal, job, &trunk_session_key)
            .await;
        // ADR-078 D5: the spawned tool call runs as the job's creator.
        let acting_for = match crate::principal::trust::cron_job_stamp(
            &principal,
            core.services().channel_port(),
            job,
            &caller_session_key,
        )
        .await
        {
            Ok(stamp) => stamp,
            Err(reason) => return Ok(("failed".to_string(), None, Some(reason))),
        };
        // Snapshot the principal's grants at fire time, then derive active
        // extensions from that same snapshot. Both values flow through the
        // canonical tool funnel so extension ownership requirements cannot be
        // bypassed by scheduled execution.
        //
        // `principal_id` must be the principal's real id (`prin_…`), NOT
        // its display name: tools that authorize against it (ChannelSend's
        // membership check matches the stored `prin_…` member row) reject
        // a name-shaped sender. The name rides along separately as
        // `principal_name` for tools that want the display string.
        let (snapshot_principal_id, snapshot_principal_name) = {
            let config = principal.config.read().await;
            core.agent_runs()
                .for_principal(&principal.id)
                .set_limit(config.governance.max_running_agents);
            (principal.id.0.clone(), config.name.clone())
        };

        // Principal services are defaults, shared with turn and IPC setup.
        crate::principal::context::install_principal_tooling(
            pm,
            &principal,
            &core,
            Arc::clone(&self.observability),
        )
        .await?;

        let wake = wake_on_completion.unwrap_or(false);
        // Uncapped unless the job set its own limit.
        let timeout = *timeout_secs;

        let config = AsyncToolConfig {
            timeout_secs: timeout,
            wake_on_completion: wake,
            principal_root_session_key: Some(caller_session_key.clone()),
            label: Some(job.name.clone()),
            principal_id: PrincipalId(snapshot_principal_id.clone()),
            compartment: acting_for.compartment.clone(),
            ..Default::default()
        };

        // The owning principal's executor: the task registers in its
        // registry, visible to and stoppable from its Async surface.
        let executor = core
            .async_executor_for(&principal.id, pm.shared_inbox_registry())
            .await;

        // The job may be older than its tool's present fields.
        let (tool_params, unknown) = core
            .dispatcher()
            .known_arguments(&principal.id, tool_name, tool_params.clone())
            .await;
        if !unknown.is_empty() {
            warn!(
                job = %job.id,
                tool = %tool_name,
                "scheduled call sent without {}, which the tool does not take",
                unknown.join(", ")
            );
        }

        // F38: route through `executor.dispatch_tool(...)` so the F37
        // canonical-funnel closure construction lives inside the
        // executor. The cron engine doesn't currently have a
        // `CancellationToken` to bridge into
        // `dispatch_tool_with_signal` — the registry-level cancel still
        // works (status flips to `Cancelled`) but the inner tool body
        // doesn't observe `is_aborted()`. Future work: wire a job-level
        // CancellationToken into `run_spawn_tool_job` and switch to
        // `dispatch_tool_with_signal`. The funnel is mandatory now,
        // which is the F38 invariant we care about.
        let context = crate::async_exec::executor::ToolDispatchContext::builder(
            tool_name.clone(),
            tool_params,
            caller_session_key.clone(),
        )
        .for_principal(snapshot_principal_id)
        .with_principal_name(snapshot_principal_name)
        // The spawned tool runs unattributed to any live turn, so
        // give it the job's ORIGIN session id as its own session
        // context (the trunk for legacy jobs) — tools that resolve
        // the caller session (Agent's `resolve_reference`,
        // session/Task attribution) refuse the funnel's "unknown"
        // default, and relative `Agent` paths follow the creating
        // conversation.
        .with_session_id(caller_session_key.clone())
        .with_acting_for(acting_for);

        let receipt = executor.dispatch_tool(&core, context, config).await?;

        // Await the task's terminal status by polling `check_status`
        // (short read-lock probes). Do NOT use
        // `AsyncExecutor::wait_for_completion` here: it holds the
        // registry read lock for the whole wait, which blocks the
        // spawned task's status write and deadlocks until the timeout.
        // A job with a limit waits for it plus a grace margin (the
        // executor flips the task to `TimedOut` itself); an uncapped job
        // waits until the task ends.
        let deadline = timeout.map(|secs| {
            tokio::time::Instant::now() + std::time::Duration::from_secs(secs.saturating_add(5))
        });
        loop {
            match executor.check_status(&receipt.task_id).await {
                Some(status) if status.is_terminal() => break Ok(map_async_status(status)),
                // Purged from the registry, or still non-terminal after
                // the wait budget: leave the run open with the task id so
                // `reconcile_running_runs` can close it later.
                None => break Ok(("running".to_string(), Some(receipt.task_id), None)),
                _ if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) => {
                    break Ok(("running".to_string(), Some(receipt.task_id), None));
                }
                _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
    }

    // ------------------------------------------------------------------
    // Delivery
    // ------------------------------------------------------------------

    /// Reconcile `CronRun` rows still marked `"running"` against the
    /// executor's task registry. Each row's `output` carries the
    /// async `task_id` we wrote at fire time; we look it up and, when
    /// terminal, finalize the row with the executor's outcome
    /// (`success`/`failed`/`timed_out`/`cancelled`) and propagate
    /// `last_status` onto the owning `CronJob`.
    pub async fn reconcile_running_runs(&self) -> Result<usize> {
        // Phase A: aggregate running rows across all loaded
        // principals. We keep `(principal_id, run)` pairs so the
        // finalize step writes back to the principal that owns the
        // job — `CronRun` itself doesn't carry a principal
        // identifier today. **Phase B.** Pair key is `PrincipalId`
        // so the engine doesn't have to resolve DID → name just to
        // look up the scheduler.
        let pairs = self.all_schedulers().await;
        let mut running: Vec<(PrincipalId, CronRun)> = Vec::new();
        for (id, scheduler) in &pairs {
            match scheduler.list_running_runs() {
                Ok(r) => {
                    for run in r {
                        running.push((id.clone(), run));
                    }
                }
                Err(e) => warn!("cron list_running_runs for {id} failed: {e}"),
            }
        }
        if running.is_empty() {
            return Ok(0);
        }

        let mut finalized = 0usize;
        for (principal_id, run) in running {
            let Some(task_id) = run.output.clone() else {
                // Running row without a task id (e.g. a Send job left
                // in this state by an older code path). Leave it.
                continue;
            };

            let (cron_status, output, error) = match self.task_status(&principal_id, &task_id).await
            {
                Some(status) if status.is_terminal() => map_async_status(status),
                Some(_) => continue,
                // The registry is process-local and its janitor can also purge
                // terminal entries. Absence proves neither completion nor
                // failure of the tool's effects. Preserve the id for diagnosis
                // and release the running row without certifying success or
                // replaying the interrupted task.
                None => {
                    let scheduler = self.scheduler_for(&principal_id).await?;
                    finalized +=
                        usize::from(finalize_missing_task(&scheduler, &run, &task_id, "failed")?);
                    continue;
                }
            };
            // Phase A: target the principal that owns this run so
            // the finalize + last_status writes land on the right
            // schedule file.
            let scheduler = self.scheduler_for(&principal_id).await?;
            if scheduler.finalize_run(&run.id, &cron_status, output.clone(), error.clone())? {
                finalized += 1;
                scheduler.set_job_last_status(&run.job_id, &cron_status)?;
                info!(
                    "🔁 Reconciled cron run {} (job={}, principal={}) → {}",
                    run.id, run.job_id, principal_id.0, cron_status
                );
            }
        }
        Ok(finalized)
    }

    /// Resolve a job's caller session for fire time (2026-09-08): the
    /// ORIGIN session the job was created from, when it still exists
    /// and is not archived; otherwise the trunk. `None` origin (legacy
    /// jobs) is the trunk by definition.
    /// Seed the one-shot welcome turn for `name` (issue #777), once ever.
    fn seed_welcome(&self, name: &str, config: &crate::principal::config::PrincipalConfig) {
        let path = match self.authority.local_cron_schedule_runtime_for_name(name) {
            Ok(path) => path.to_path_buf(),
            Err(e) => {
                warn!("no schedule for the welcome of '{name}': {e}");
                return;
            }
        };
        match crate::principal::genesis::seed_welcome_job(&path, config, chrono::Utc::now()) {
            Ok(true) => info!("👋 Scheduled the welcome for '{name}'"),
            Ok(false) => {}
            Err(e) => warn!("could not schedule the welcome for '{name}': {e:#}"),
        }
    }

    async fn resolve_origin_session(
        &self,
        principal: &Arc<crate::principal::Principal>,
        job: &CronJob,
        trunk_session_key: &str,
    ) -> String {
        let Some(origin) = job.origin_session.clone() else {
            return trunk_session_key.to_string();
        };
        if origin == trunk_session_key || origin.is_empty() {
            return trunk_session_key.to_string();
        }
        let mut manager = peko_session::manager::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir());
        match manager.list_all_sessions(false).await {
            Ok(metas) => {
                let live = metas.iter().any(|m| m.session_id.to_string() == origin);
                if live {
                    origin
                } else {
                    warn!(
                        job = %job.id,
                        origin_session = %origin,
                        "cron job's origin session is gone; firing from the trunk"
                    );
                    trunk_session_key.to_string()
                }
            }
            Err(e) => {
                warn!(job = %job.id, "cron origin-session lookup failed ({e}); firing from the trunk");
                trunk_session_key.to_string()
            }
        }
    }
}

/// How often a fire that waits for a busy session looks again.
const SESSION_BUSY_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// A cron turn's hold on the session it runs in.
enum SessionClaim {
    /// The session's run permit, as every message's own turn holds it:
    /// whoever writes meanwhile sees a running turn and is queued for it.
    Permit(peko_session::RunPermitGuard),
    /// A group's session. Its turns take no permit: the channel's responder
    /// watches the run itself (`daemon::channel_binding`).
    Group,
}

/// Hold `session` for a cron turn, or `None` while a run is going there.
async fn try_claim_session(
    pm: &Arc<PrincipalManager>,
    principal: &Arc<crate::principal::Principal>,
    session: &str,
) -> Option<SessionClaim> {
    let turns = pm.peer_child_turns_for(principal).await.ok();
    try_claim(
        pm,
        turns.as_deref(),
        in_group(turns.as_deref(), session).await,
        session,
    )
    .await
}

/// Hold `session` for a cron turn once no run is going there. No deadline:
/// runs have no time limit, and stopping the run ends the wait.
async fn claim_session(
    pm: &Arc<PrincipalManager>,
    principal: &Arc<crate::principal::Principal>,
    session: &str,
) -> SessionClaim {
    let turns = pm.peer_child_turns_for(principal).await.ok();
    let in_group = in_group(turns.as_deref(), session).await;
    loop {
        if let Some(claim) = try_claim(pm, turns.as_deref(), in_group, session).await {
            return claim;
        }
        tokio::time::sleep(SESSION_BUSY_POLL).await;
    }
}

async fn in_group(
    turns: Option<&crate::principal::child_turns::PeerChildTurns>,
    session: &str,
) -> bool {
    let Some(turns) = turns else {
        return false;
    };
    let channel = turns.session_channel(session).await;
    turns.in_group(channel.as_ref().map(|c| c.0.as_str())).await
}

async fn try_claim(
    pm: &Arc<PrincipalManager>,
    turns: Option<&crate::principal::child_turns::PeerChildTurns>,
    in_group: bool,
    session: &str,
) -> Option<SessionClaim> {
    // Runs that take no permit: a group's turns, and `Agent` runs outside
    // a person's conversation. Looked at first, so waiting for one never
    // holds the permit.
    if let Some(turns) = turns {
        if turns.executor().has_active_run_for_child(session).await {
            return None;
        }
    }
    if in_group {
        return Some(SessionClaim::Group);
    }
    let permit = pm.shared_inbox_registry().try_acquire_run(session).await?;
    Some(SessionClaim::Permit(permit))
}

/// Send turns and SpawnTool runs without an attached async task id belong to
/// the previous daemon lifetime on first open. A SpawnTool start row has no id
/// while awaiting completion; a restart in that window otherwise coalesces all
/// future fires forever. Close these rows as partial-outcome failures, retaining
/// history and cadence. Attached task ids remain with the async reconciler.
/// This is not a periodic janitor operation: live runs also lack task ids.
fn recover_interrupted_runs(scheduler: &CronScheduler) -> Result<usize> {
    let mut recovered = 0;
    for run in scheduler.list_running_runs()? {
        let Some(job) = scheduler.get_job(&run.job_id)? else {
            continue;
        };
        let action = match job.action {
            CronJobAction::Send { .. } => "Send",
            CronJobAction::SpawnTool { .. } if run.output.is_none() => "SpawnTool",
            CronJobAction::SpawnTool { .. } => continue,
        };
        // A restart says nothing about the job's health, so the run is
        // `interrupted`: it neither resets nor counts toward the retry
        // budget (peko-benchmark
        // `docs/RESPONSIBILITY_MASTER_RERUN2_MIMO_2026-10-20.md`).
        if scheduler.finalize_run(
            &run.id,
            peko_cron::INTERRUPTED_STATUS,
            run.output,
            Some(format!(
                "daemon restarted before cron {action} completed; outcome may be partial"
            )),
        )? {
            scheduler.set_job_last_status(&job.id, peko_cron::INTERRUPTED_STATUS)?;
            recovered += 1;
            warn!(run_id = %run.id, job_id = %job.id, action, "Recovered interrupted cron run");
        }
    }
    Ok(recovered)
}

/// Missing process-local evidence never certifies the tool's external effects.
/// After a restart (`status` [`peko_cron::INTERRUPTED_STATUS`]) the task was
/// lost with the old process; at any other time it was purged unseen, which
/// counts as a failure.
fn finalize_missing_task(
    scheduler: &CronScheduler,
    run: &CronRun,
    task_id: &str,
    status: &str,
) -> Result<bool> {
    if !scheduler.finalize_run(
        &run.id,
        status,
        Some(task_id.to_string()),
        Some(format!(
            "async task {task_id} missing from registry; outcome unknown and may be partial"
        )),
    )? {
        return Ok(false);
    }
    scheduler.set_job_last_status(&run.job_id, status)?;
    warn!(run_id = %run.id, job_id = %run.job_id, task_id, "Cron task outcome unavailable");
    Ok(true)
}

/// Translate a terminal `AsyncTaskStatus` into the wire string the cron
/// `CronRun.status` field has historically used.
///
/// `Completed` is collapsed to `"success"` so existing users (the CLI
/// renderer, history grep) keep matching what the `Send` path emitted.
/// Failures / timeouts / cancellations keep the executor's names so an
/// operator can correlate cron history with `Async action output`. The caller
/// gates on [`AsyncTaskStatus::is_terminal`] so non-terminal variants
/// (Pending, Running) never reach this match; the catch-all arm is a
/// defensive `unreachable!` for that contract.
fn map_async_status(status: AsyncTaskStatus) -> (String, Option<String>, Option<String>) {
    debug_assert!(
        status.is_terminal(),
        "map_async_status called with non-terminal status: {status:?}"
    );
    match status {
        AsyncTaskStatus::Completed { result } => {
            let rendered = result
                .data
                .as_ref()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "<no result data>".to_string());
            // In-band failure: the tool executed without a transport
            // error, but its payload reports failure (`"success": false`
            // or a non-empty `"error"`) — built-ins fail as tool errors,
            // but MCP and workspace tools may still answer this way. Record
            // the run as failed so the history, the `cron.result` audit
            // event, and the consecutive-failure retry budget reflect
            // what actually happened instead of accumulating green
            // "success" rows for pings that never posted.
            if let Some(v) = result.data.as_ref() {
                let declared_failure = v.get("success").and_then(|s| s.as_bool()) == Some(false)
                    || v.get("error")
                        .and_then(|e| e.as_str())
                        .is_some_and(|s| !s.is_empty());
                if declared_failure {
                    let err = v
                        .get("error")
                        .and_then(|e| e.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("tool reported success:false")
                        .to_string();
                    return ("failed".to_string(), Some(rendered), Some(err));
                }
            }
            ("success".to_string(), Some(rendered), None)
        }
        AsyncTaskStatus::Failed { error } => ("failed".to_string(), None, Some(error)),
        AsyncTaskStatus::Cancelled => (
            "cancelled".to_string(),
            None,
            Some("cancelled by user".to_string()),
        ),
        AsyncTaskStatus::TimedOut { error } => ("timed_out".to_string(), None, Some(error)),
        _ => unreachable!("caller must gate on AsyncTaskStatus::is_terminal()"),
    }
}

/// Resolve a `PrincipalId` (typically a wire-format DID) to a loaded
/// `Arc<Principal>`. Tries the manager's primary id-keyed lookup first
/// (cheap), then falls back to a DID scan.
///
/// **Phase B.** The wire identity is the DID (`CronJob::principal_id`,
/// `ActorRef::Principal`'s inner `PrincipalDID`), but the manager's
/// internal hashmap is keyed by the *generated* `PrincipalId` that
/// `PrincipalManager::create` minted at construction time. In the
/// freshly-created case those two strings differ; the DID lookup is
/// what makes the wire identity work.
/// Resolve a `Principal` by its `PrincipalId` (wire form).
///
/// The manager's `principals` hash is keyed by the internal
/// `PrincipalId::generate()` — NOT by the DID that travels on the
/// wire. Callers receiving a wire `PrincipalId` (from `CronJob`,
/// `CronRemove`, etc.) must try both lookups. Public so the cron
/// IPC handler can reuse this rather than duplicating the logic.
pub(crate) async fn resolve_principal(
    pm: &PrincipalManager,
    principal_id: &PrincipalId,
) -> Option<Arc<crate::principal::Principal>> {
    if let Some(p) = pm.get(principal_id.clone()).await {
        return Some(p);
    }
    pm.find_by_did(&principal_id.0).await
}

/// At most this many conversations get a keepalive turn per fire
/// (ADR-096 D4); the rest wait for the next fire, oldest first.
const MAX_CONVERSATIONS_PER_FIRE: usize = 4;

/// Whether `job` is the principal's seeded keepalive firing in its
/// trunk, the fire that answers other pekos' posts in their own
/// conversations (ADR-096).
fn is_trunk_keepalive(job: &CronJob, session: &str, trunk: &str) -> bool {
    job.id == crate::principal::genesis::KEEPALIVE_JOB_ID && session == trunk
}

/// The text a cron message job's turn gets when it fires in a
/// conversation (a session bound to a channel). The turn's reply is
/// posted to that conversation as written. Without saying so, the model
/// delivered a reminder twice (once with `ChannelSend`, once as the
/// reply) and posted job bookkeeping ("reminder delivered, job fired")
/// to the person.
fn conversation_fire_message(job: &peko_cron::CronJob, message: &str) -> String {
    let name = if job.name.is_empty() {
        &job.id
    } else {
        &job.name
    };
    format!(
        "[cron] Your scheduled job `{name}` fired in this conversation. Your reply is posted \
         here exactly as you write it; sending it with ChannelSend as well posts it twice. \
         Unless your role says otherwise, reply with only what the people here should read: \
         for a reminder, the reminder itself.\n\n{message}"
    )
}

/// `job`'s name as a notice quotes it. Whoever had the peko make the job
/// may have chosen it, so it stays one short line.
fn shown_job_name(job: &peko_cron::CronJob) -> String {
    const LONGEST: usize = 80;
    let name = if job.name.trim().is_empty() {
        &job.id
    } else {
        &job.name
    };
    let line = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = peko_tools_core::neutralize_runtime_tags(&line);
    let mut short: String = line.chars().take(LONGEST).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

/// What a welcome that says no hello records.
const NO_WELCOME: &str = "The owner had already written; no welcome was needed.";

/// How many messages `person` has posted in their direct conversation with
/// `peko`.
async fn messages_from(
    port: &Arc<dyn peko_channel::ChannelPort>,
    peko: &peko_subject::PrincipalId,
    person: &peko_subject::ActorRef,
) -> usize {
    let me = port.actor_info(&peko_subject::ActorRef::from(peko)).await;
    let them = port.actor_info(person).await;
    let dm = peko_channel::dm_channel_id(&me.dm_key(), &them.dm_key());
    let theirs = port.key_of(person);
    port.peek_with_ids(&dm, &peko_channel::Checkpoint::default())
        .await
        .unwrap_or_default()
        .iter()
        .filter(|(_, event)| {
            matches!(event, peko_channel::ChannelEvent::Posted { author, react: None, .. }
                if author.parse::<peko_subject::ActorRef>().is_ok_and(|a| port.key_of(&a) == theirs))
        })
        .count()
}

/// Whether any of the posts `waiting` (line ids in `channel`) came from a
/// turn acting for a visitor (ADR-134 D9).
async fn waiting_origin(
    port: &Arc<dyn peko_channel::ChannelPort>,
    channel: &peko_channel::ChannelId,
    waiting: &[peko_channel::port::TaskId],
) -> bool {
    if waiting.is_empty() {
        return false;
    }
    let Ok(events) = port
        .peek_with_ids(channel, &peko_channel::Checkpoint::default())
        .await
    else {
        return false;
    };
    events.iter().any(|(id, event)| {
        waiting.contains(id) && crate::daemon::channel_binding::post_origin(event).is_some()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    /// A message job that fires in a conversation is told that its reply
    /// is what the people there read, so it neither sends the reminder a
    /// second time nor reports on the job.
    #[test]
    fn conversation_fires_say_the_reply_is_the_message() {
        let mut job = recovery_job(PrincipalId("prin_x".into()));
        job.name = "water".into();
        let framed = super::conversation_fire_message(&job, "Remind Sam to drink water.");
        assert!(framed.contains("`water`"), "{framed}");
        assert!(framed.contains("Your reply is posted"), "{framed}");
        assert!(framed.contains("posts it twice"), "{framed}");
        assert!(
            framed.ends_with("\n\nRemind Sam to drink water."),
            "{framed}"
        );
    }

    use super::*;
    use crate::common::paths::PathResolver;
    use crate::engine::tool_runtime::ToolRuntime;

    use crate::principal::config::{
        PrincipalConfig, PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
        PrincipalRoutingConfig,
    };
    use crate::principal::{
        DefaultPrincipalMemoryFactory, DefaultPrincipalRouterFactory, PrincipalManager,
    };
    use chrono::{Duration, Utc};
    use peko_auth::Exposure;
    use peko_auth::{Permission, PermissionGrant};

    use peko_providers::mock::MockAdapter;
    use peko_providers::resolver::LlmResolver;
    use peko_subject::ActorRef;
    use peko_tools_core::ToolResult;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn recovery_job(principal_id: PrincipalId) -> CronJob {
        CronJob {
            id: "send-recovery".into(),
            name: "send-recovery".into(),
            principal_id,
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::Send {
                message: "check commitments".into(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        }
    }

    fn open_recovery_run(job_id: &str, id: &str) -> CronRun {
        CronRun {
            id: id.into(),
            job_id: job_id.into(),
            started_at: Utc::now(),
            finished_at: None,
            status: "running".into(),
            output: None,
            error: None,
        }
    }

    #[test]
    fn interrupted_recovery_preserves_tracked_spawn_tasks_and_disabled_schedules() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("cron.json");
        let scheduler = CronScheduler::new(&path).unwrap();
        let mut send = recovery_job(PrincipalId("crony".into()));
        send.enabled = false;
        scheduler.add_job(&send).unwrap();
        scheduler
            .record_run(&open_recovery_run(&send.id, "abandoned"))
            .unwrap();
        let mut done = open_recovery_run(&send.id, "done");
        done.status = "success".into();
        done.finished_at = Some(Utc::now());
        done.output = Some("previous reply".into());
        scheduler.record_run(&done).unwrap();
        let mut spawn = send.clone();
        spawn.id = "spawn-recovery".into();
        spawn.action = CronJobAction::SpawnTool {
            tool_name: "Bash".into(),
            tool_params: serde_json::json!({}),
            wake_on_completion: Some(false),
            timeout_secs: Some(60),
        };
        scheduler.add_job(&spawn).unwrap();
        let mut task_run = open_recovery_run(&spawn.id, "spawn-active");
        task_run.output = Some("task:existing".into());
        scheduler.record_run(&task_run).unwrap();
        scheduler
            .record_run(&open_recovery_run(&spawn.id, "spawn-untracked"))
            .unwrap();
        assert_eq!(recover_interrupted_runs(&scheduler).unwrap(), 2);
        assert_eq!(recover_interrupted_runs(&scheduler).unwrap(), 0);
        let reopened = CronScheduler::new(path).unwrap();
        let history = reopened.get_run_history(&send.id, 10).unwrap();
        let failed = history.iter().find(|r| r.id == "abandoned").unwrap();
        assert_eq!(failed.status, peko_cron::INTERRUPTED_STATUS);
        assert!(failed.finished_at.is_some());
        assert!(failed
            .error
            .as_deref()
            .unwrap()
            .contains("outcome may be partial"));
        let successful = history.iter().find(|r| r.id == "done").unwrap();
        assert_eq!(successful.status, "success");
        assert_eq!(successful.output, done.output);
        let running = reopened.list_running_runs().unwrap();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].id, "spawn-active");
        let spawn_history = reopened.get_run_history(&spawn.id, 10).unwrap();
        let failed_spawn = spawn_history
            .iter()
            .find(|r| r.id == "spawn-untracked")
            .unwrap();
        assert_eq!(failed_spawn.status, peko_cron::INTERRUPTED_STATUS);
        assert!(failed_spawn.finished_at.is_some());
        assert!(failed_spawn
            .error
            .as_deref()
            .unwrap()
            .contains("cron SpawnTool"));
        let updated_spawn = reopened.get_job(&spawn.id).unwrap().unwrap();
        assert!(!updated_spawn.enabled);
        assert_eq!(updated_spawn.next_run, spawn.next_run);
        let updated = reopened.get_job(&send.id).unwrap().unwrap();
        assert!(!updated.enabled);
        assert_eq!(updated.next_run, send.next_run);
        assert_eq!(updated.run_count, 0);
        // A restart is not the job's failure: the retry budget is untouched.
        assert_eq!(
            updated.last_status.as_deref(),
            Some(peko_cron::INTERRUPTED_STATUS)
        );
        assert_eq!(updated.consecutive_failures, 0);
        assert_eq!(updated_spawn.consecutive_failures, 0);
    }

    #[tokio::test]
    async fn first_open_send_recovery_unblocks_fires_and_never_reaps_live_alias_runs() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let did = PrincipalId::from_did(&principal.did().await);
        let resolver = PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = CronScheduler::new(resolver.cron_schedule("crony")).unwrap();
        let job = recovery_job(did.clone());
        scheduler.add_job(&job).unwrap();
        scheduler
            .record_run(&open_recovery_run(&job.id, "previous-daemon"))
            .unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager),
            Weak::new(),
        );
        let loaded = engine.scheduler_for(&did).await.unwrap();
        assert!(loaded.list_running_runs().unwrap().is_empty());
        assert_eq!(
            loaded.get_run_history(&job.id, 10).unwrap()[0].status,
            peko_cron::INTERRUPTED_STATUS
        );
        assert_eq!(loaded.due_jobs(Utc::now()).unwrap().len(), 1);
        loaded
            .record_run(&open_recovery_run(&job.id, "current-daemon"))
            .unwrap();
        let alias = engine.clone().scheduler_for(&principal.id).await.unwrap();
        assert_eq!(alias.list_running_runs().unwrap()[0].id, "current-daemon");
        // The interrupted run is not counted toward the retry budget.
        assert_eq!(
            alias
                .get_job(&job.id)
                .unwrap()
                .unwrap()
                .consecutive_failures,
            0
        );
        loaded
            .finalize_run("current-daemon", "cancelled", None, None)
            .unwrap();
        engine.execute_job(job.clone()).await.unwrap();
        let history = loaded.get_run_history(&job.id, 10).unwrap();
        assert!(
            history.iter().any(|r| r.status == "success"),
            "due Send must execute after first-open recovery"
        );
        assert!(loaded.list_running_runs().unwrap().is_empty());
    }

    /// The fresh run the recovery tests fire after a restart. It runs in
    /// process: these tests are about recovery, not the shell. With `Bash`
    /// the run started PowerShell, whose start is CPU-bound (about 0.9 s on
    /// an idle machine) and grows with load; on a busy Windows runner it
    /// passed the job's 10 s limit and the run ended `timed_out`.
    struct CronRecoveredStubTool;

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for CronRecoveredStubTool {
        fn name(&self) -> &str {
            "cron_recovered_stub"
        }
        fn description(&self) -> String {
            "stub tool for cron restart-recovery tests".to_string()
        }
        async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({"stdout": "cron-recovered"}))
        }
    }

    async fn register_recovered_stub(tooling: &ToolRuntime) {
        tooling
            .tooling()
            .catalog()
            .register(
                Arc::new(CronRecoveredStubTool),
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;
    }

    fn recovered_stub_action() -> CronJobAction {
        CronJobAction::SpawnTool {
            tool_name: "cron_recovered_stub".into(),
            tool_params: serde_json::json!({}),
            wake_on_completion: Some(false),
            timeout_secs: Some(10),
        }
    }

    #[tokio::test]
    async fn first_open_untracked_spawn_recovery_unblocks_tools_and_preserves_live_runs() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let did = PrincipalId::from_did(&principal.did().await);
        let resolver = PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tooling = ToolRuntime::with_workspace(resolver.clone(), tmp.path())
            .await
            .unwrap();
        let scheduler = CronScheduler::new(resolver.cron_schedule("crony")).unwrap();
        register_recovered_stub(&tooling).await;
        let mut job = recovery_job(did.clone());
        job.action = recovered_stub_action();
        scheduler.add_job(&job).unwrap();
        scheduler
            .record_run(&open_recovery_run(&job.id, "previous-daemon"))
            .unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager),
            Arc::downgrade(tooling.tooling()),
        );
        let loaded = engine.scheduler_for(&did).await.unwrap();
        assert!(loaded.list_running_runs().unwrap().is_empty());
        assert_eq!(
            loaded.get_run_history(&job.id, 10).unwrap()[0].status,
            peko_cron::INTERRUPTED_STATUS
        );
        assert_eq!(loaded.due_jobs(Utc::now()).unwrap().len(), 1);
        loaded
            .record_run(&open_recovery_run(&job.id, "current-daemon"))
            .unwrap();
        let alias = engine.clone().scheduler_for(&principal.id).await.unwrap();
        assert_eq!(alias.list_running_runs().unwrap()[0].id, "current-daemon");
        loaded
            .finalize_run("current-daemon", "cancelled", None, None)
            .unwrap();
        engine.execute_job(job.clone()).await.unwrap();
        let history = loaded.get_run_history(&job.id, 10).unwrap();
        assert!(
            history.iter().any(|r| r.status == "success"
                && r.output
                    .as_deref()
                    .is_some_and(|s| s.contains("cron-recovered"))),
            "due tool must execute after first-open recovery: {history:?}"
        );
        assert!(loaded.list_running_runs().unwrap().is_empty());
    }

    /// Echoes the arguments it is called with.
    struct EchoTool;

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }
        fn description(&self) -> String {
            "echo".to_string()
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {
                "note": {"type": "string"}
            }, "required": ["note"]})
        }
        /// `text` is another name for `note`.
        async fn resolve_call(
            &self,
            params: &serde_json::Value,
            _ctx: &peko_tools_core::ToolContext,
        ) -> anyhow::Result<Option<serde_json::Value>> {
            let mut out = params.clone();
            Ok(out
                .as_object_mut()
                .and_then(|p| p.remove("text"))
                .map(|text| {
                    out["note"] = text;
                    out
                }))
        }
        async fn execute(&self, params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            Ok(params)
        }
    }

    /// A job stored with a field its tool does not have runs without it;
    /// another name for a field still reaches the tool.
    #[tokio::test]
    async fn a_stored_tool_job_with_a_stray_field_still_runs() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let did = PrincipalId::from_did(&principal.did().await);
        let resolver = PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tooling = ToolRuntime::with_workspace(resolver.clone(), tmp.path())
            .await
            .unwrap();
        tooling
            .tooling()
            .catalog()
            .register_system(
                Arc::new(EchoTool),
                crate::tools::metadata::ToolSource::BuiltIn,
            )
            .await;
        let scheduler = CronScheduler::new(resolver.cron_schedule("crony")).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager),
            Arc::downgrade(tooling.tooling()),
        );
        for (id, params, status) in [
            (
                "stray",
                serde_json::json!({"note": "hi", "timeout_ms": 1000}),
                "success",
            ),
            (
                "other-name",
                serde_json::json!({"text": "hi", "timeout_ms": 1000}),
                "success",
            ),
            ("missing", serde_json::json!({"timeout_ms": 1000}), "failed"),
        ] {
            let mut job = recovery_job(did.clone());
            job.id = id.into();
            job.action = CronJobAction::SpawnTool {
                tool_name: "echo".into(),
                tool_params: params,
                wake_on_completion: Some(false),
                timeout_secs: Some(10),
            };
            scheduler.add_job(&job).unwrap();
            engine.execute_job(job).await.unwrap();
            let run = scheduler.get_run_history(id, 1).unwrap().remove(0);
            assert_eq!(run.status, status, "{run:?}");
            let output = run.output.unwrap_or_default();
            assert_eq!(output.contains("hi"), status == "success", "{output}");
            assert!(!output.contains("timeout_ms"), "{output}");
        }
    }

    #[tokio::test]
    async fn attached_task_restart_recovery_preserves_partial_effects_and_unblocks_future_ticks() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let did = PrincipalId::from_did(&principal.did().await);
        let resolver = PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tooling = ToolRuntime::with_workspace(resolver.clone(), tmp.path())
            .await
            .unwrap();
        let scheduler = CronScheduler::new(resolver.cron_schedule("crony")).unwrap();
        register_recovered_stub(&tooling).await;
        let mut job = recovery_job(did.clone());
        job.action = recovered_stub_action();
        scheduler.add_job(&job).unwrap();
        // An effect happened before the previous daemon lost its result.
        // Recovery must preserve it, never replay the old task, and never
        // certify that the full operation completed.
        let partial_effect = tmp.path().join("partial-effect.txt");
        std::fs::write(&partial_effect, "one external effect").unwrap();
        let mut abandoned = open_recovery_run(&job.id, "previous-daemon");
        abandoned.output = Some("tool:previous-daemon".into());
        scheduler.record_run(&abandoned).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager),
            Arc::downgrade(tooling.tooling()),
        );
        let loaded = engine.scheduler_for(&did).await.unwrap();
        // First-open recovery checks the fresh executor immediately rather
        // than leaving a due job blocked until the hourly janitor.
        assert!(loaded.list_running_runs().unwrap().is_empty());
        assert_eq!(engine.reconcile_running_runs().await.unwrap(), 0);
        let recovered = loaded.get_run_history(&job.id, 10).unwrap();
        assert_eq!(recovered[0].status, peko_cron::INTERRUPTED_STATUS);
        assert_eq!(recovered[0].output, abandoned.output);
        assert!(recovered[0]
            .error
            .as_deref()
            .unwrap()
            .contains("may be partial"));
        assert_eq!(
            std::fs::read_to_string(&partial_effect).unwrap(),
            "one external effect"
        );
        assert_eq!(loaded.due_jobs(Utc::now()).unwrap().len(), 1);
        loaded
            .record_run(&open_recovery_run(&job.id, "current-daemon"))
            .unwrap();
        let alias = engine.clone().scheduler_for(&principal.id).await.unwrap();
        assert_eq!(alias.list_running_runs().unwrap()[0].id, "current-daemon");
        loaded
            .finalize_run("current-daemon", "cancelled", None, None)
            .unwrap();
        engine.execute_job(job.clone()).await.unwrap();
        let history = loaded.get_run_history(&job.id, 10).unwrap();
        assert!(
            history.iter().any(|r| r.status == "success"
                && r.output
                    .as_deref()
                    .is_some_and(|s| s.contains("cron-recovered"))),
            "due tool must execute after first-open recovery: {history:?}"
        );
        assert!(loaded.list_running_runs().unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(&partial_effect).unwrap(),
            "one external effect"
        );
        assert_eq!(engine.reconcile_running_runs().await.unwrap(), 0);
    }

    /// In-band tool failure must not record as cron success: a
    /// `Completed` task whose payload declares `success: false`
    /// (ChannelSendResult) or carries a non-empty `error` string (Agent
    /// error envelope) maps to a `failed` run with the error surfaced.
    #[test]
    fn map_async_status_honors_in_band_failure() {
        let ok = map_async_status(AsyncTaskStatus::Completed {
            result: ToolResult::success(serde_json::json!({
                "success": true, "channel": "chan_x", "error": null
            })),
        });
        assert_eq!(ok.0, "success");

        let send_fail = map_async_status(AsyncTaskStatus::Completed {
            result: ToolResult::success(serde_json::json!({
                "success": false, "error": "caller is not a member of this channel"
            })),
        });
        assert_eq!(send_fail.0, "failed");
        assert_eq!(
            send_fail.2.as_deref(),
            Some("caller is not a member of this channel")
        );

        let agent_fail = map_async_status(AsyncTaskStatus::Completed {
            result: ToolResult::success(serde_json::json!({
                "error": "slug 'cron-ping' is already used"
            })),
        });
        assert_eq!(agent_fail.0, "failed");
        assert!(agent_fail.2.unwrap().contains("already used"));

        // A plain success payload without the envelope fields stays success.
        let plain = map_async_status(AsyncTaskStatus::Completed {
            result: ToolResult::success(serde_json::json!("done")),
        });
        assert_eq!(plain.0, "success");
    }

    fn engine_from_tmp(tmp: &TempDir) -> CronEngine {
        let idle = Arc::new(IdleDetector::new());
        let obs = Arc::new(Observability::new("daemon"));
        // Phase A: the engine derives per-principal schedulers
        // from the typed path resolver. The legacy
        // `tmp.path().join("cron.json")` is gone.
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        CronEngine::new(resolver, idle, obs, None, std::sync::Weak::new())
    }

    /// Run the jobs due now and wait for them, as `check_and_run`
    /// would in the background. Returns how many ran.
    async fn run_due_jobs(engine: &CronEngine) -> usize {
        let due = engine.due_jobs(Utc::now()).await;
        let ran = due.len();
        for job in due {
            engine.execute_job(job).await.unwrap();
        }
        ran
    }

    async fn setup_principal_manager(tmp: &TempDir) -> Arc<PrincipalManager> {
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");

        let workspace = tmp.path().join("pekos");
        tokio::fs::create_dir_all(&workspace).await.unwrap();

        let catalog_path = tmp.path().join("models.toml");
        let (resolver, adapter) = LlmResolver::mock(MockAdapter::new(), catalog_path).await;
        adapter.queue_text("Hello from cron");
        Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(resolver),
        )
    }

    async fn create_test_principal(
        manager: &PrincipalManager,
        workspace: &std::path::Path,
        name: &str,
    ) -> Arc<crate::principal::Principal> {
        // Phase A: agents live in the Shared tier
        // (`{config_dir}/pekos/{name}/agents`). In tests the
        // `workspace` passed in is the Shared principal root
        // (`{tmp}/principals`), so `agents` is just one join below.
        let roles_dir = workspace.join(name).join("roles");
        tokio::fs::create_dir_all(&roles_dir).await.unwrap();
        let prompt_path = roles_dir.join("primary.md");
        let prompt_body = format!(
            "---\ndescription: \"Test assistant for {name}\"\n---\n\n\
             You are {name}, a test assistant. Reply concisely.\n"
        );
        tokio::fs::write(&prompt_path, prompt_body).await.unwrap();

        let config = test_config(name);
        manager.create(config).await.unwrap()
    }

    fn test_config(name: &str) -> PrincipalConfig {
        PrincipalConfig {
            actor_key: None,
            name: name.to_string(),
            id: None,
            did: None,
            owner: ActorRef::User("test-owner".into()),
            identity: PrincipalIdentityConfig {
                display_name: Some(name.to_string()),
                description: Some(format!("The {name} peko")),
                avatar: None,
            },
            intent: PrincipalIntentConfig::default(),
            governance: PrincipalGovernanceConfig::default(),
            routing: PrincipalRoutingConfig::default(),
            exposure: Exposure::Private,
            status: None,
            boot_state: None,
            permissions: vec![PermissionGrant {
                subject: ActorRef::Public,
                permission: Permission::Chat,
                granted_at: chrono::Utc::now().to_rfc3339(),
                granted_by: ActorRef::User("test-owner".into()),
            }],
            preferred_model_id: Some("mock".to_string()),
            quota: None,
            bootstrap: None,
        }
    }

    #[tokio::test]
    async fn test_cron_engine_creation() {
        let tmp = TempDir::new().unwrap();
        let _engine = engine_from_tmp(&tmp);
    }

    #[tokio::test]
    async fn test_check_and_run_empty() {
        let tmp = TempDir::new().unwrap();
        let engine = engine_from_tmp(&tmp);
        assert!(engine.check_and_run().await.is_ok());
    }

    #[tokio::test]
    async fn test_check_idle_empty() {
        let tmp = TempDir::new().unwrap();
        let engine = engine_from_tmp(&tmp);
        assert!(engine.check_idle().await.is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn genesis_completion_persists_success_and_leaves_failure_retryable() {
        peko_identity::init_test_env();
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let paths = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let engine = CronEngine::new(
            paths.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            Weak::new(),
        );

        for (name, model, expected_status, expected_state) in [
            (
                "ready",
                "mock",
                "success",
                crate::principal::config::BootState::Organized,
            ),
            (
                "retry",
                "missing-model",
                peko_cron::MODEL_UNUSABLE_STATUS,
                crate::principal::config::BootState::GenesisPending,
            ),
        ] {
            let mut config = test_config(name);
            config.preferred_model_id = Some(model.into());
            config.intent.setup = vec!["Install ripgrep".into()];
            let principal = manager.create(config).await.unwrap();
            crate::principal::genesis::seed_boot_defaults(&manager, &paths)
                .await
                .unwrap();
            let scheduler = CronScheduler::new(paths.cron_schedule(name)).unwrap();
            let job = scheduler
                .get_job(crate::principal::genesis::GENESIS_JOB_ID)
                .unwrap()
                .unwrap();
            engine.execute_job(job).await.unwrap();

            let runs = scheduler
                .get_run_history(crate::principal::genesis::GENESIS_JOB_ID, 1)
                .unwrap();
            assert_eq!(runs[0].status, expected_status, "{name}: {:?}", runs[0]);
            assert!(runs[0].finished_at.is_some());
            assert!(scheduler
                .get_job(crate::principal::genesis::GENESIS_JOB_ID)
                .unwrap()
                .is_none());
            assert_eq!(principal.config.read().await.boot_state(), expected_state);
            // ADR-106: the setup steps get a turn of their own, right
            // after a first turn that succeeded, and only then.
            assert_eq!(
                scheduler
                    .get_job(crate::principal::genesis::SETUP_JOB_ID)
                    .unwrap()
                    .is_some(),
                expected_status == "success",
                "{name}"
            );
            // Issue #777: with setup steps, the welcome waits for them.
            assert!(scheduler
                .get_job(crate::principal::genesis::WELCOME_JOB_ID)
                .unwrap()
                .is_none());
            let persisted: PrincipalConfig = toml::from_str(
                &std::fs::read_to_string(principal.workspace_path.join("peko.toml")).unwrap(),
            )
            .unwrap();
            assert_eq!(persisted.boot_state(), expected_state);

            let report = crate::principal::genesis::seed_boot_defaults(&manager, &paths)
                .await
                .unwrap();
            assert_eq!(
                report.genesis_seeded.contains(&name.to_string()),
                expected_status != "success"
            );
        }
    }

    /// Issue #818: a seed's bootstrap commands, as a definition carries
    /// them. `passes` is whether the one step's command exits with 0;
    /// `needs_fix` makes it pass only once `fixed` is in the peko's folder.
    fn bootstrap_of(
        then: crate::principal::bootstrap::Then,
        bash: &str,
        powershell: &str,
    ) -> crate::principal::bootstrap::BootstrapConfig {
        crate::principal::bootstrap::BootstrapConfig {
            then,
            steps: vec![crate::principal::bootstrap::BootstrapStep {
                name: "Check Python".into(),
                bash: Some(bash.into()),
                powershell: Some(powershell.into()),
                ..Default::default()
            }],
        }
    }

    async fn bootstrap_engine(tmp: &TempDir) -> (Arc<PrincipalManager>, PathResolver, CronEngine) {
        peko_identity::init_test_env();
        let manager = setup_principal_manager(tmp).await;
        let paths = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let engine = CronEngine::new(
            paths.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            Weak::new(),
        );
        (manager, paths, engine)
    }

    fn local_of(principal: &crate::principal::Principal) -> std::path::PathBuf {
        crate::principal::setup_status::local_root(&principal.memory.sessions_dir())
    }

    /// Issue #818: a bootstrap command that fails stops genesis before
    /// any model call and says which step failed. Nothing runs it again
    /// until the owner asks; then it picks up and the first turn follows.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_failed_bootstrap_command_stops_genesis_before_the_model() {
        use crate::principal::bootstrap::Then;
        use crate::principal::genesis::{GENESIS_JOB_ID, SETUP_JOB_ID, WELCOME_JOB_ID};
        let tmp = TempDir::new().unwrap();
        let (manager, paths, engine) = bootstrap_engine(&tmp).await;

        // "mock" answers: were the model called, the run would succeed.
        let mut config = test_config("desk");
        config.preferred_model_id = Some("mock".into());
        let bootstrap = bootstrap_of(
            Then::Continue,
            "test -f fixed || { echo 'python3: not found' >&2; exit 7; }",
            "if (-not (Test-Path fixed)) { [Console]::Error.WriteLine('python3: not found'); exit 7 }",
        );
        config.bootstrap = Some(bootstrap.clone());
        let principal = manager.create(config).await.unwrap();
        crate::principal::bootstrap::accept(&local_of(&principal), &bootstrap).unwrap();
        crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        let scheduler = CronScheduler::new(paths.cron_schedule("desk")).unwrap();
        let job = scheduler.get_job(GENESIS_JOB_ID).unwrap().unwrap();
        engine.execute_job(job).await.unwrap();

        let run = &scheduler.get_run_history(GENESIS_JOB_ID, 1).unwrap()[0];
        assert_eq!(run.status, "failed", "{run:?}");
        let error = run.error.clone().unwrap_or_default();
        assert!(
            error.starts_with(
                "bootstrap step 1 (\"Check Python\") failed: its command exited with 7"
            ),
            "{error}"
        );
        assert!(error.contains("python3: not found"), "{error}");
        // The owner is told, through the first turn's failure.
        assert_eq!(
            crate::principal::genesis::first_turn_failure(&scheduler).as_deref(),
            Some(error.as_str())
        );
        assert_eq!(
            principal.config.read().await.boot_state(),
            crate::principal::config::BootState::GenesisPending
        );
        assert!(scheduler.get_job(SETUP_JOB_ID).unwrap().is_none());
        assert!(scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());

        // A restart does not run the command again.
        let report = crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        assert!(!report.genesis_seeded.contains(&"desk".to_string()));
        assert!(scheduler.get_job(GENESIS_JOB_ID).unwrap().is_none());

        // The owner fixes it and starts the first turn again.
        std::fs::write(principal.workspace_path.join("fixed"), "").unwrap();
        let config = principal.config.read().await.clone();
        assert!(crate::principal::genesis::rearm_first_turn(
            &scheduler,
            &config,
            chrono::Utc::now()
        )
        .unwrap());
        let job = scheduler.get_job(GENESIS_JOB_ID).unwrap().unwrap();
        engine.execute_job(job).await.unwrap();
        let run = &scheduler.get_run_history(GENESIS_JOB_ID, 1).unwrap()[0];
        assert_eq!(run.status, "success", "{run:?}");
        assert_eq!(
            principal.config.read().await.boot_state(),
            crate::principal::config::BootState::Organized
        );
        // The usual end of a first turn with no setup steps.
        assert!(scheduler.get_job(WELCOME_JOB_ID).unwrap().is_some());
    }

    /// Issue #818: `then = "finish"` ends genesis once the commands are
    /// done. The model is never checked or called: this peko's model does
    /// not exist, which fails any turn that reaches it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn bootstrap_commands_can_finish_genesis_without_a_model() {
        use crate::principal::bootstrap::Then;
        use crate::principal::genesis::{GENESIS_JOB_ID, SETUP_JOB_ID, WELCOME_JOB_ID};
        let tmp = TempDir::new().unwrap();
        let (manager, paths, engine) = bootstrap_engine(&tmp).await;

        for (name, model) in [("nomodel", None), ("ghost", Some("missing-model"))] {
            let mut config = test_config(name);
            config.preferred_model_id = model.map(str::to_string);
            let bootstrap = bootstrap_of(
                Then::Finish,
                "echo ready > bootstrapped.txt",
                "Set-Content -Encoding ascii bootstrapped.txt ready",
            );
            config.bootstrap = Some(bootstrap.clone());
            let principal = manager.create(config).await.unwrap();
            crate::principal::bootstrap::accept(&local_of(&principal), &bootstrap).unwrap();
            crate::principal::genesis::seed_boot_defaults(&manager, &paths)
                .await
                .unwrap();
            let scheduler = CronScheduler::new(paths.cron_schedule(name)).unwrap();
            let job = scheduler.get_job(GENESIS_JOB_ID).unwrap().unwrap();
            engine.execute_job(job).await.unwrap();

            let run = &scheduler.get_run_history(GENESIS_JOB_ID, 1).unwrap()[0];
            assert_eq!(run.status, "success", "{name}: {run:?}");
            assert!(
                run.output
                    .as_deref()
                    .is_some_and(|o| o.contains("No model was called")),
                "{name}: {run:?}"
            );
            assert!(principal.workspace_path.join("bootstrapped.txt").exists());
            assert_eq!(
                principal.config.read().await.boot_state(),
                crate::principal::config::BootState::Organized,
                "{name}"
            );
            assert!(scheduler.get_job(GENESIS_JOB_ID).unwrap().is_none());
            // Nothing that would call a model follows.
            assert!(scheduler.get_job(SETUP_JOB_ID).unwrap().is_none());
            assert!(scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());
            // Done is done: a restart seeds no first turn.
            let report = crate::principal::genesis::seed_boot_defaults(&manager, &paths)
                .await
                .unwrap();
            assert!(!report.genesis_seeded.contains(&name.to_string()));
        }
    }

    /// Issue #818: commands nobody accepted are not run, whatever the
    /// definition says, and a peko without any behaves as before.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn bootstrap_commands_run_only_when_accepted_and_only_when_declared() {
        use crate::principal::bootstrap::Then;
        use crate::principal::genesis::GENESIS_JOB_ID;
        let tmp = TempDir::new().unwrap();
        let (manager, paths, engine) = bootstrap_engine(&tmp).await;

        // A definition that gained commands without the create gate.
        let mut config = test_config("edited");
        config.preferred_model_id = Some("mock".into());
        config.bootstrap = Some(bootstrap_of(
            Then::Continue,
            "echo x > ran.txt",
            "Set-Content -Encoding ascii ran.txt x",
        ));
        let principal = manager.create(config).await.unwrap();
        crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        let scheduler = CronScheduler::new(paths.cron_schedule("edited")).unwrap();
        let job = scheduler.get_job(GENESIS_JOB_ID).unwrap().unwrap();
        engine.execute_job(job).await.unwrap();
        let run = &scheduler.get_run_history(GENESIS_JOB_ID, 1).unwrap()[0];
        assert_eq!(run.status, "failed", "{run:?}");
        assert!(
            run.error
                .as_deref()
                .is_some_and(|e| e.contains("were not approved")),
            "{run:?}"
        );
        assert!(!principal.workspace_path.join("ran.txt").exists());

        // No `[bootstrap]`: the first turn runs as it always has.
        let mut config = test_config("plain");
        config.preferred_model_id = Some("mock".into());
        let principal = manager.create(config).await.unwrap();
        crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        let scheduler = CronScheduler::new(paths.cron_schedule("plain")).unwrap();
        let job = scheduler.get_job(GENESIS_JOB_ID).unwrap().unwrap();
        engine.execute_job(job).await.unwrap();
        let run = &scheduler.get_run_history(GENESIS_JOB_ID, 1).unwrap()[0];
        assert_eq!(run.status, "success", "{run:?}");
        assert!(!crate::principal::bootstrap::state_path(&local_of(&principal)).exists());
    }

    /// Issue #777: a new peko with no setup steps says hello once its
    /// first turn is done, in its owner's direct conversation, which it
    /// opens though the owner has not written yet.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_new_peko_welcomes_its_owner_once_its_first_turns_are_done() {
        use crate::principal::genesis::{GENESIS_JOB_ID, SETUP_JOB_ID, WELCOME_JOB_ID};
        use peko_channel::ChannelPort;
        const WELCOME: &str = "Hi! I'm ada. Tell me what to look into first.";

        peko_identity::init_test_env();
        let tmp = TempDir::new().unwrap();
        let paths = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(paths.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                paths.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm)
            .with_channel_port(Arc::clone(&port)),
        );
        let tooling = manager.tooling();
        tooling.services().set_channel_port(Arc::clone(&port));
        let engine = CronEngine::new(
            paths.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            Arc::downgrade(&tooling),
        );

        let principal = manager.create(test_config("ada")).await.unwrap();
        crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        let scheduler = CronScheduler::new(paths.cron_schedule("ada")).unwrap();
        assert!(scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());

        adapter.queue_text("Organized.");
        let genesis = scheduler.get_job(GENESIS_JOB_ID).unwrap().unwrap();
        engine.execute_job(genesis).await.unwrap();
        assert!(scheduler.get_job(SETUP_JOB_ID).unwrap().is_none());
        let welcome = scheduler
            .get_job(WELCOME_JOB_ID)
            .unwrap()
            .expect("no setup steps: the first turns end with genesis");

        adapter.queue_text(WELCOME);
        engine.execute_job(welcome).await.unwrap();
        let runs = scheduler.get_run_history(WELCOME_JOB_ID, 1).unwrap();
        assert_eq!(runs[0].status, "success", "{runs:?}");
        assert!(scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());
        let asked = format!("{:?}", adapter.recorded_requests().last().unwrap().messages);
        assert!(asked.contains("[welcome]"), "{asked}");

        // The owner reads it in their DM with ada, from ada.
        let owner = principal.config.read().await.owner.clone();
        let me = port.actor_info(&ActorRef::from(&principal.id)).await;
        let them = port.actor_info(&owner).await;
        let dm = peko_channel::dm_channel_id(&me.dm_key(), &them.dm_key());
        let posts = store
            .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        assert!(
            posts.iter().any(|(_, ev)| matches!(ev,
                peko_channel::ChannelEvent::Posted { author, text, .. }
                    if text == WELCOME && author.contains(&principal.id.0))),
            "{posts:?}"
        );

        // Once: a later boot or setup run schedules no second welcome.
        crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        let config = principal.config.read().await.clone();
        engine.seed_welcome("ada", &config);
        assert!(scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());
    }

    /// A peko with conversations and a scripted model, for turns that meet
    /// in one conversation.
    pub(crate) struct Talking {
        _tmp: TempDir,
        pub(crate) manager: Arc<PrincipalManager>,
        pub(crate) engine: CronEngine,
        scheduler: CronScheduler,
        pub(crate) adapter: MockAdapter,
        store: Arc<peko_channel::ChannelStore>,
        pub(crate) principal: Arc<crate::principal::Principal>,
        pub(crate) owner: ActorRef,
    }

    impl Talking {
        pub(crate) async fn new() -> Self {
            Self::with_inboxes(crate::async_exec::executor::standalone_inbox_registry()).await
        }

        pub(crate) async fn with_inboxes(inboxes: Arc<peko_session::InboxRegistry>) -> Self {
            peko_identity::init_test_env();
            let tmp = TempDir::new().unwrap();
            // A turn opens the identity folder of the platform default home, so
            // every test that makes one of these runs serially.
            std::env::set_var("PEKO_HOME", tmp.path());
            let paths = PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            );
            let tool_runtime = ToolRuntime::with_workspace(paths.clone(), tmp.path())
                .await
                .expect("tool runtime should initialize");
            let (llm, adapter) =
                LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
            let store = Arc::new(peko_channel::ChannelStore::new(
                peko_channel::ChannelConfig {
                    runtime_dir: tmp.path().join("channels"),
                    shared_dir: None,
                },
            ));
            let port = Arc::clone(&store) as Arc<dyn peko_channel::ChannelPort>;
            let manager = Arc::new(
                PrincipalManager::with_path_resolver(
                    paths.clone(),
                    Arc::new(DefaultPrincipalMemoryFactory),
                    Arc::new(DefaultPrincipalRouterFactory),
                    inboxes,
                )
                .with_tooling(tool_runtime.tooling().clone())
                .with_resolver(llm)
                .with_channel_port(Arc::clone(&port)),
            );
            let tooling = manager.tooling();
            tooling.services().set_channel_port(port);
            let engine = CronEngine::new(
                paths.clone(),
                Arc::new(IdleDetector::new()),
                Arc::new(Observability::new("daemon")),
                Some(manager.clone()),
                Arc::downgrade(&tooling),
            );
            let principal = manager.create(test_config("ada")).await.unwrap();
            let owner = principal.config.read().await.owner.clone();
            Self {
                scheduler: CronScheduler::new(paths.cron_schedule("ada")).unwrap(),
                _tmp: tmp,
                manager,
                engine,
                adapter,
                store,
                principal,
                owner,
            }
        }

        /// The owner writes to the peko, as `peko send` and Peko Chat do.
        pub(crate) fn write(&self, text: &str) -> tokio::task::JoinHandle<Result<String, String>> {
            let (manager, id) = (Arc::clone(&self.manager), self.principal.id.clone());
            let (owner, text) = (self.owner.clone(), text.to_string());
            tokio::spawn(async move {
                let channel = ChannelContext {
                    kind: ChannelKind::Cli,
                    streaming: true,
                };
                manager
                    .receive_streaming(id, owner, text, channel, Box::new(|_| {}), None)
                    .await
                    .map(|r| r.content)
                    .map_err(|e| e.to_string())
            })
        }

        fn fire(&self, job: CronJob) -> tokio::task::JoinHandle<()> {
            let engine = self.engine.clone();
            tokio::spawn(async move { engine.execute_job(job).await.unwrap() })
        }

        /// A job made in the owner's conversation with the peko.
        async fn reminder(&self) -> CronJob {
            let ingress = self
                .manager
                .ensure_peer_child_ingress(&self.principal, &self.owner)
                .await
                .unwrap();
            let mut job = recovery_job(self.principal.id.clone());
            job.action = CronJobAction::Send {
                message: "remind them of the dentist".into(),
                target: None,
                model: None,
                when: None,
            };
            job.origin_session = Some(ingress.child_id);
            self.scheduler.add_job(&job).unwrap();
            job
        }

        pub(crate) async fn until_asked(&self, calls: usize) {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                while self.adapter.recorded_requests().len() < calls {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the model was not called");
        }

        pub(crate) fn asked(&self, call: usize) -> String {
            format!("{:?}", self.adapter.recorded_requests()[call].messages)
        }

        pub(crate) async fn until_posted(&self, posts: usize) {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                while self.posts().await.len() < posts {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("a message was not answered");
        }

        /// What the conversation reads, in order.
        pub(crate) async fn posts(&self) -> Vec<String> {
            use peko_channel::ChannelPort as _;
            let me = self
                .store
                .actor_info(&ActorRef::from(&self.principal.id))
                .await;
            let them = self.store.actor_info(&self.owner).await;
            let dm = peko_channel::dm_channel_id(&me.dm_key(), &them.dm_key());
            self.store
                .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
                .await
                .unwrap()
                .into_iter()
                .filter_map(|(_, event)| match event {
                    peko_channel::ChannelEvent::Posted { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        }
    }

    pub(crate) async fn done<T>(task: tokio::task::JoinHandle<T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(20), task)
            .await
            .expect("still waiting")
            .unwrap()
    }

    /// The owner writes while the peko says hello. The message used to be
    /// refused ("has an active run in flight") and never answered: the
    /// welcome turn held no permit, so the message started a turn of its
    /// own. The turn had asked its model already, so the message is
    /// answered right after it, in a turn for the owner, and the hello,
    /// which would read as the answer, is not posted.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_during_the_welcome_is_answered_after_it() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();

        t.adapter.queue_text("Hi! I'm ada.");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("Yes, I can read PDFs.");
        t.adapter.queue_text("And spreadsheets.");
        let welcoming = t.fire(welcome);
        t.until_asked(1).await;
        assert!(t.asked(0).contains("[welcome]"));

        for message in ["Can you read PDFs?", "And spreadsheets?"] {
            let taken = done(t.write(message)).await;
            assert!(
                taken
                    .as_ref()
                    .is_ok_and(|r| r == crate::principal::manager::QUEUED_NOTICE),
                "{taken:?}"
            );
        }
        release.notify_one();
        done(welcoming).await;
        t.until_posted(4).await;

        assert_eq!(
            t.posts().await,
            [
                "Can you read PDFs?",
                "And spreadsheets?",
                "Yes, I can read PDFs.",
                "And spreadsheets."
            ]
        );
        assert!(t.asked(1).contains("Can you read PDFs?"));
        assert!(!t.asked(1).contains("And spreadsheets?"));
        let runs = t.scheduler.get_run_history(WELCOME_JOB_ID, 1).unwrap();
        assert_eq!(runs[0].status, "success", "{runs:?}");
        assert_eq!(runs[0].output.as_deref(), Some(NO_WELCOME));

        // The conversation goes on, whether the last turn is just ending
        // or has ended.
        t.adapter.queue_text("Good night.");
        done(t.write("Good night!")).await.unwrap();
        t.until_posted(6).await;
        assert_eq!(t.posts().await.last().unwrap(), "Good night.");
    }

    /// The welcome took the owner's message in while it worked: what it
    /// ends with is their answer, and is posted.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_welcome_that_took_a_message_in_posts_its_reply() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();

        t.adapter
            .queue_tool_call("t1", "Nothing", serde_json::json!({}));
        let release = t.adapter.hold_last();
        t.adapter.queue_text("I'm ada, and yes, I read PDFs.");
        let welcoming = t.fire(welcome);
        t.until_asked(1).await;
        done(t.write("Can you read PDFs?")).await.unwrap();
        release.notify_one();
        done(welcoming).await;

        let asked = t.asked(1);
        let told = asked
            .find(
                "If a message from them follows this one, answer it instead of only saying hello.",
            )
            .expect("the welcome does not say to answer a message");
        let message = asked.find("Can you read PDFs?").expect("no message");
        assert!(told < message, "{asked}");
        assert_eq!(
            t.posts().await,
            ["Can you read PDFs?", "I'm ada, and yes, I read PDFs."]
        );
    }

    /// With setup steps the hello may report a failed one, so it is posted
    /// though the owner wrote meanwhile.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_welcome_after_setup_steps_is_posted_all_the_same() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        t.principal.config.write().await.intent.setup = vec!["Install jq".into()];
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();

        t.adapter.queue_text("Hi! jq did not install.");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("Yes.");
        let welcoming = t.fire(welcome);
        t.until_asked(1).await;
        done(t.write("Can you read PDFs?")).await.unwrap();
        release.notify_one();
        done(welcoming).await;
        t.until_posted(3).await;

        assert_eq!(
            t.posts().await,
            ["Can you read PDFs?", "Hi! jq did not install.", "Yes."]
        );
    }

    /// A message queued while the welcome holds the session, only to find
    /// that no hello is needed, is answered: its sender could not take the
    /// session, and nobody else looks.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_queued_behind_a_skipped_welcome_is_answered() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();
        let ingress = t
            .manager
            .ensure_peer_child_ingress(&t.principal, &t.owner)
            .await
            .unwrap();
        let inboxes = t.manager.shared_inbox_registry();
        let held = inboxes.try_acquire_run(&ingress.child_id).await.unwrap();

        t.adapter.queue_text("Your desk is set up.");
        let taken = done(t.write("Set up my desk.")).await.unwrap();
        assert_eq!(taken, crate::principal::manager::QUEUED_NOTICE);
        // The welcome is the next to hold the session.
        let welcoming = t.fire(welcome);
        drop(held);
        done(welcoming).await;
        t.until_posted(2).await;

        assert_eq!(t.posts().await, ["Set up my desk.", "Your desk is set up."]);
        let runs = t.scheduler.get_run_history(WELCOME_JOB_ID, 1).unwrap();
        assert_eq!(runs[0].output.as_deref(), Some(NO_WELCOME));
    }

    /// An owner who writes before the welcome fires gets no hello in the
    /// middle of their conversation: `peko send --wait` took it for the
    /// answer to their next question (2026-12-24, three of four live runs).
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_owner_who_wrote_first_gets_no_welcome() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();

        t.adapter.queue_text("Your desk is set up.");
        done(t.write("Set up my desk.")).await.unwrap();
        t.until_posted(2).await;
        done(t.fire(welcome)).await;

        assert_eq!(t.posts().await, ["Set up my desk.", "Your desk is set up."]);
        assert_eq!(t.adapter.recorded_requests().len(), 1, "no model call");
        let runs = t.scheduler.get_run_history(WELCOME_JOB_ID, 1).unwrap();
        assert_eq!(runs[0].status, "success", "{runs:?}");
        assert!(t.scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());
    }

    /// With setup steps, a failed one may still be news to that owner: the
    /// turn runs, for that alone, and says nothing when there is none.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_owner_who_wrote_first_still_hears_of_a_failed_setup_step() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        t.principal.config.write().await.intent.setup = vec!["Install jq".into()];
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();

        t.adapter.queue_text("Hello to you.");
        done(t.write("Hello.")).await.unwrap();
        t.until_posted(2).await;
        t.adapter.queue_text("NO_REPLY");
        done(t.fire(welcome)).await;

        assert!(t.asked(1).contains("do not introduce yourself"));
        assert_eq!(t.posts().await, ["Hello.", "Hello to you."]);
    }

    /// That turn takes in a message queued behind it, and nobody else will
    /// answer it, so its brief says to.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_queued_behind_a_late_welcome_is_answered_by_it() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        t.principal.config.write().await.intent.setup = vec!["Install jq".into()];
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        let welcome = t.scheduler.get_job(WELCOME_JOB_ID).unwrap().unwrap();
        let ingress = t
            .manager
            .ensure_peer_child_ingress(&t.principal, &t.owner)
            .await
            .unwrap();
        let inboxes = t.manager.shared_inbox_registry();
        let held = inboxes.try_acquire_run(&ingress.child_id).await.unwrap();

        t.adapter.queue_text("Your desk is set up.");
        let taken = done(t.write("Set up my desk.")).await.unwrap();
        assert_eq!(taken, crate::principal::manager::QUEUED_NOTICE);
        let welcoming = t.fire(welcome);
        drop(held);
        done(welcoming).await;
        t.until_posted(2).await;

        let asked = t.asked(0);
        let brief = asked
            .find("If a message from your owner follows this one, answer it.")
            .expect("the brief says to answer");
        assert!(asked[brief..].contains("Set up my desk."), "{asked}");
        assert_eq!(t.adapter.recorded_requests().len(), 1);
        assert_eq!(t.posts().await, ["Set up my desk.", "Your desk is set up."]);
    }

    /// A message sent while any cron turn in the conversation still works
    /// (here it goes on after a tool call) is steered into that turn.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_during_a_reminder_is_steered_into_it() {
        let t = Talking::new().await;
        let job = t.reminder().await;
        t.adapter
            .queue_tool_call("t1", "Nothing", serde_json::json!({}));
        let release = t.adapter.hold_last();
        t.adapter
            .queue_text("Dentist at five, and yes, it is cold out.");
        let reminding = t.fire(job.clone());
        t.until_asked(1).await;

        let taken = done(t.write("Is it cold out?")).await;
        assert!(
            taken
                .as_ref()
                .is_ok_and(|r| r == crate::principal::manager::QUEUED_NOTICE),
            "{taken:?}"
        );
        release.notify_one();
        done(reminding).await;

        assert!(t.asked(1).contains("Is it cold out?"));
        assert_eq!(
            t.adapter.recorded_requests().len(),
            2,
            "no turn of its own for a message the running turn took in"
        );
        assert_eq!(
            t.posts().await,
            [
                "Is it cold out?",
                "Dentist at five, and yes, it is cold out."
            ]
        );
        let runs = t.scheduler.get_run_history(&job.id, 1).unwrap();
        assert_eq!(runs[0].status, "success", "{runs:?}");
    }

    /// A turn that crashes in a conversation is a failed run too: the row
    /// is closed, and the conversation answers the next message.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_reminder_that_crashes_in_a_conversation_is_closed() {
        let t = Talking::new().await;
        let job = t.reminder().await;
        t.adapter
            .queue_stream_response(peko_providers::mock::MockResponse::Panic(
                "a turn that crashes".into(),
            ));
        done(t.fire(job.clone())).await;

        assert!(t.scheduler.list_running_runs().unwrap().is_empty());
        let run = t.scheduler.get_run_history(&job.id, 1).unwrap().remove(0);
        assert_eq!(run.status, "failed", "{run:?}");
        assert!(
            format!("{run:?}").contains("a turn that crashes"),
            "{run:?}"
        );

        t.adapter.queue_text("Still here.");
        assert_eq!(done(t.write("Hello?")).await.unwrap(), "Still here.");
    }

    /// The other way round: a reminder that comes due while the peko is
    /// answering waits for that turn. It used to be refused the same way,
    /// and a one-shot was lost.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_reminder_due_during_a_turn_fires_after_it() {
        let t = Talking::new().await;
        let job = t.reminder().await;
        t.adapter.queue_text("It is cold out.");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("Dentist at five.");
        let answering = t.write("Is it cold out?");
        t.until_asked(1).await;

        let reminding = t.fire(job.clone());
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!reminding.is_finished(), "the reminder waits");
        assert_eq!(t.adapter.recorded_requests().len(), 1);
        release.notify_one();
        assert_eq!(done(answering).await.unwrap(), "It is cold out.");
        done(reminding).await;

        assert_eq!(
            t.posts().await,
            ["Is it cold out?", "It is cold out.", "Dentist at five."]
        );
        let runs = t.scheduler.get_run_history(&job.id, 1).unwrap();
        assert_eq!(runs[0].status, "success", "{runs:?}");
    }

    /// ADR-104 D5: the owner stops a first turn. The fire is recorded as
    /// stopped, the peko is organized, and genesis is not run again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_turn_the_owner_stops_is_over() {
        peko_identity::init_test_env();
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let paths = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let engine = CronEngine::new(
            paths.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            Weak::new(),
        );
        let mut config = test_config("halted");
        config.preferred_model_id = Some("mock".into());
        config.intent.setup = vec!["Install ripgrep".into()];
        let principal = manager.create(config).await.unwrap();
        assert!(!principal.main_run.stop(), "nothing runs yet");
        crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        let scheduler = CronScheduler::new(paths.cron_schedule("halted")).unwrap();
        let job = scheduler
            .get_job(crate::principal::genesis::GENESIS_JOB_ID)
            .unwrap()
            .unwrap();

        // Stop the turn the moment it is in flight.
        let stopper = {
            let principal = Arc::clone(&principal);
            tokio::spawn(async move {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while !principal.main_run.stop() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the turn never started"
                    );
                    tokio::task::yield_now().await;
                }
            })
        };
        engine.execute_job(job).await.unwrap();
        stopper.await.unwrap();

        let runs = scheduler
            .get_run_history(crate::principal::genesis::GENESIS_JOB_ID, 1)
            .unwrap();
        assert_eq!(runs[0].status, peko_cron::STOPPED_STATUS, "{:?}", runs[0]);
        assert!(!principal.main_run.is_running());
        assert_eq!(
            principal.config.read().await.boot_state(),
            crate::principal::config::BootState::Organized
        );
        let report = crate::principal::genesis::seed_boot_defaults(&manager, &paths)
            .await
            .unwrap();
        assert!(
            !report.genesis_seeded.contains(&"halted".to_string()),
            "a stopped first turn is not run again"
        );
        // ADR-106: the owner stopped the peko; setup waits for them.
        assert!(scheduler
            .get_job(crate::principal::genesis::SETUP_JOB_ID)
            .unwrap()
            .is_none());
        assert_eq!(
            peko_cron::status_resets_failures(peko_cron::STOPPED_STATUS),
            None
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_check_and_run_executes_principal_job() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "crony").await;

        let idle = Arc::new(IdleDetector::new());
        let obs = Arc::new(Observability::new("daemon"));
        // Phase A: build a resolver pointed at this test's tmp so
        // the engine can derive per-principal schedule files.
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        // Schedule file lives at the typed per-principal path
        // (`<resolver>.cron_schedule("crony")`), not the legacy
        // `<tmp>/cron.json`.
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            idle,
            obs,
            Some(manager.clone()),
            std::sync::Weak::new(),
        );

        let job = CronJob {
            id: "job-1".to_string(),
            name: "test-job".to_string(),
            // **Phase B.** Cron jobs key on the principal's stable
            // DID, which is also what `principal.did()` returns.
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::Send {
                message: "Hello from cron".to_string(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        assert_eq!(run_due_jobs(&engine).await, 1);

        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        let success = runs.iter().find(|r| r.status == "success");
        assert!(
            success.is_some(),
            "expected a successful run in history, got: {runs:?}"
        );

        // A cron turn is not activity: only people talking to the
        // principal reset its idle window (`peko_cron::idle`).
        assert_eq!(
            engine.idle_detector.last_activity(&principal.id.0).await,
            engine.idle_detector.last_activity("never-seen").await,
            "a cron Send must not record activity"
        );

        // Avoid dropping the principal early; it is not needed after this.
        drop(principal);
    }

    /// A router whose first turn crashes.
    #[derive(Default)]
    struct CrashingOnceRouter(std::sync::atomic::AtomicBool);

    struct CrashingOnceRouterFactory;

    #[async_trait::async_trait]
    impl crate::principal::router::PrincipalRouter for CrashingOnceRouter {
        async fn route(
            &self,
            _ctx: crate::principal::router::RouterContext,
        ) -> Result<crate::principal::router::RouteDecision, crate::principal::router::RouterError>
        {
            assert!(
                self.0.swap(true, std::sync::atomic::Ordering::SeqCst),
                "a turn that crashes"
            );
            Ok(crate::principal::router::RouteDecision::Respond {
                response: "fine again".into(),
            })
        }
    }

    #[async_trait::async_trait]
    impl crate::principal::factory::PrincipalRouterFactory for CrashingOnceRouterFactory {
        async fn create(
            &self,
            _config: &PrincipalConfig,
            _memory: Arc<dyn crate::principal::memory::PrincipalMemory>,
            _workspace_path: &std::path::Path,
            _resolver: Option<Arc<LlmResolver>>,
            _plan_port: Arc<dyn peko_plan::PlanPort>,
        ) -> Arc<dyn crate::principal::router::PrincipalRouter> {
            Arc::new(CrashingOnceRouter::default())
        }
    }

    /// A turn that crashes is a failed run: its row is closed with the
    /// reason, it counts toward the retry budget, and the job fires again.
    #[tokio::test]
    async fn a_crashed_run_is_closed_and_the_job_fires_again() {
        peko_identity::init_test_env();
        let tmp = TempDir::new().unwrap();
        let paths = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let manager = Arc::new(PrincipalManager::with_path_resolver(
            paths.clone(),
            Arc::new(DefaultPrincipalMemoryFactory),
            Arc::new(CrashingOnceRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        ));
        let principal = manager.create(test_config("ada")).await.unwrap();
        let engine = CronEngine::new(
            paths.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager),
            Weak::new(),
        );
        let scheduler = CronScheduler::new(paths.cron_schedule("ada")).unwrap();
        let job = recovery_job(PrincipalId::from_did(&principal.did().await));
        scheduler.add_job(&job).unwrap();

        engine.execute_job(job.clone()).await.unwrap();
        assert!(scheduler.list_running_runs().unwrap().is_empty());
        let run = scheduler.get_run_history(&job.id, 1).unwrap().remove(0);
        assert_eq!(run.status, "failed");
        let why = run.error.unwrap();
        assert!(why.contains("a turn that crashes"), "{why}");
        let after = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(after.consecutive_failures, 1);
        assert!(after.next_run > Utc::now());

        engine.execute_job(after).await.unwrap();
        let run = scheduler.get_run_history(&job.id, 1).unwrap().remove(0);
        assert_eq!(run.status, "success", "{run:?}");
    }

    /// A due message job on `expr`, which replaces a good expression in
    /// the schedule file: creation refuses one that cannot fire.
    async fn due_on(t: &Talking, expr: &str) -> CronJob {
        let mut job = recovery_job(t.principal.id.clone());
        job.schedule = peko_cron::ScheduleKind::Cron {
            expr: "0 9 * * *".into(),
            tz: None,
        };
        t.scheduler.add_job(&job).unwrap();
        let path = PathResolver::with_dirs(
            t._tmp.path().join("config"),
            t._tmp.path().join("data"),
            t._tmp.path().join("cache"),
        )
        .cron_schedule("ada");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("0 9 * * *", expr)).unwrap();
        t.scheduler.get_job(&job.id).unwrap().unwrap()
    }

    /// The last occurrence of a dated cron expression runs once.
    #[tokio::test]
    #[serial_test::serial]
    async fn a_cron_expression_with_no_time_left_runs_once() {
        let t = Talking::new().await;
        t.adapter.queue_text("done");
        let job = due_on(&t, "0 0 9 1 1 * 2020").await;

        t.engine.execute_job(job.clone()).await.unwrap();

        let after = t.scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(after.last_status.as_deref(), Some("success"));
        assert!(after.next_run > Utc::now() + Duration::days(365 * 50));
    }

    /// A schedule that cannot be read ends the job's fires, as a failure,
    /// rather than firing it on every poll.
    #[tokio::test]
    #[serial_test::serial]
    async fn an_unreadable_schedule_does_not_fire_on_every_poll() {
        let t = Talking::new().await;
        t.adapter.queue_text("done");
        let job = due_on(&t, "whenever").await;

        t.engine.execute_job(job.clone()).await.unwrap_err();

        assert!(t.scheduler.list_running_runs().unwrap().is_empty());
        let after = t.scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(after.last_status.as_deref(), Some("failed"));
        assert_eq!((after.run_count, after.consecutive_failures), (1, 1));
        assert!(after.next_run > Utc::now() + Duration::days(365 * 50));
    }

    /// ADR-089 D6: while the peko's model lane is down, a due model fire
    /// is deferred to the lane's next attempt — no run, no model call, no
    /// failure counted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fire_waits_while_the_peko_s_model_is_down() {
        let tmp = TempDir::new().unwrap();
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm),
        );
        let workspace = tmp.path().join("pekos");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let principal = create_test_principal(&manager, &workspace, "patient").await;
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = CronScheduler::new(resolver.cron_schedule("patient")).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        // Another conversation found the peko's model unreachable.
        let lane = principal
            .config
            .read()
            .await
            .preferred_model_id
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let parked = principal.parking.park(
            "some-conversation",
            None,
            &lane,
            crate::common::disruption::Disrupted {
                kind: crate::common::disruption::PROVIDER_UNREACHABLE,
                message: "error sending request".into(),
                resets_at: None,
            },
            Utc::now(),
        );

        let principal_id = PrincipalId::from_did(&principal.did().await);
        let mut job =
            crate::principal::genesis::keepalive_job(&manager_config(&principal).await, Utc::now())
                .unwrap();
        job.principal_id = principal_id;
        job.next_run = Utc::now() - Duration::seconds(1);
        scheduler.add_job(&job).unwrap();

        engine.execute_job(job.clone()).await.unwrap();
        let deferred = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(
            deferred.last_status.as_deref(),
            Some(peko_cron::DEFERRED_STATUS)
        );
        assert_eq!(
            deferred.next_run, parked.next_attempt_at,
            "fires when the lane may be back"
        );
        assert_eq!(deferred.consecutive_failures, 0, "not a failure");
        assert!(
            scheduler.get_run_history(&job.id, 10).unwrap().is_empty(),
            "no run"
        );
        assert!(adapter.recorded_requests().is_empty(), "no model call");
    }

    /// ADR-083: an attention-gated fire with nothing waiting is a quiet
    /// tick (no model call, no run row); a job that failed since the last
    /// turn, or a last turn an hour old, makes the next fire run.
    #[tokio::test(flavor = "multi_thread")]
    async fn attention_fires_are_quiet_until_something_waits() {
        let tmp = TempDir::new().unwrap();
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        adapter.queue_text("checked the failure");
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm),
        );
        let workspace = tmp.path().join("pekos");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let principal = create_test_principal(&manager, &workspace, "hush").await;
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = CronScheduler::new(resolver.cron_schedule("hush")).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        let principal_id = PrincipalId::from_did(&principal.did().await);
        let mut tick =
            crate::principal::genesis::keepalive_job(&manager_config(&principal).await, Utc::now())
                .unwrap();
        tick.principal_id = principal_id.clone();
        tick.next_run = Utc::now() - Duration::seconds(1);
        tick.last_run = Some(Utc::now() - Duration::minutes(5));
        scheduler.add_job(&tick).unwrap();

        engine.execute_job(tick.clone()).await.unwrap();
        let quiet = scheduler.get_job(&tick.id).unwrap().unwrap();
        assert_eq!(quiet.last_status.as_deref(), Some(peko_cron::QUIET_STATUS));
        assert!(quiet.next_run > Utc::now(), "the schedule advanced");
        assert_eq!(quiet.last_run, tick.last_run, "no turn recorded");
        assert!(scheduler.get_run_history(&tick.id, 10).unwrap().is_empty());
        assert!(adapter.recorded_requests().is_empty(), "no model call");

        // Another job failed after the last turn: the next fire runs.
        let mut failed = tick.clone();
        failed.id = "nightly".into();
        failed.name = "nightly".into();
        failed.action = CronJobAction::SpawnTool {
            tool_name: "Bash".into(),
            tool_params: serde_json::json!({}),
            wake_on_completion: None,
            timeout_secs: None,
        };
        scheduler.add_job(&failed).unwrap();
        scheduler
            .update_job_after_run(&failed.id, "failed", Utc::now() + Duration::days(1))
            .unwrap();
        let due = scheduler.get_job(&tick.id).unwrap().unwrap();
        engine.execute_job(due).await.unwrap();
        let runs = scheduler.get_run_history(&tick.id, 10).unwrap();
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].status, "success", "{runs:?}");
        assert_eq!(adapter.recorded_requests().len(), 1);

        // Nothing new since that turn: quiet again; an old last turn
        // runs regardless (no reply is queued, so it is attempted).
        let after = scheduler.get_job(&tick.id).unwrap().unwrap();
        engine.execute_job(after.clone()).await.unwrap();
        assert_eq!(adapter.recorded_requests().len(), 1);
        scheduler.delete_job(&failed.id).unwrap();
        let mut stale = scheduler.get_job(&tick.id).unwrap().unwrap();
        stale.last_run = Some(Utc::now() - Duration::minutes(61));
        assert!(
            engine.quiet_tick(&stale).await.unwrap(),
            "an hour is not long"
        );
        stale.last_run = Some(Utc::now() - Duration::hours(25));
        assert!(!engine.quiet_tick(&stale).await.unwrap());

        // A plan step ready to start is standing work: the fire runs.
        let recent = scheduler.get_job(&tick.id).unwrap().unwrap();
        assert!(engine.quiet_tick(&recent).await.unwrap());
        let now = Utc::now();
        principal
            .plan_port
            .create(
                principal.id.clone(),
                "ship".into(),
                vec![peko_plan::PlanNode {
                    node_id: peko_plan::NodeId::generate(),
                    step: "write the release notes".into(),
                    status: peko_plan::PlanNodeStatus::Pending,
                    depends_on: vec![],
                    evidence: None,
                    blocked_reason: None,
                    created_at: now,
                    updated_at: now,
                    check_at: None,
                }],
            )
            .await
            .unwrap();
        assert!(!engine.quiet_tick(&recent).await.unwrap());
    }

    /// ADR-080 D9: the seeded memory job waits for a quiet stretch. A due
    /// fire an hour after someone talked to the principal is held until
    /// four hours after that, writing no run row; once the principal has
    /// been quiet that long, the fire runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn quiet_fires_wait_for_a_quiet_stretch() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "sleepy").await;
        let idle = Arc::new(IdleDetector::new());
        let talked = Utc::now() - Duration::hours(1);
        idle.record_activity_at(&principal.id.0, talked).await;
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = CronScheduler::new(resolver.cron_schedule("sleepy")).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::clone(&idle),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        let seeded_at = Utc::now() - Duration::days(1);
        let mut job =
            crate::principal::genesis::memory_job(&manager_config(&principal).await, seeded_at)
                .unwrap();
        job.principal_id = PrincipalId::from_did(&principal.did().await);
        scheduler.add_job(&job).unwrap();

        engine.execute_job(job.clone()).await.unwrap();
        let held = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(held.last_status.as_deref(), Some(peko_cron::QUIET_STATUS));
        assert_eq!(held.next_run, talked + Duration::hours(4));
        assert!(held.last_run.is_none(), "no turn recorded");
        assert!(scheduler.get_run_history(&job.id, 10).unwrap().is_empty());

        // Quiet for five hours: the fire is not held.
        let sleepy = Arc::new(IdleDetector::new());
        sleepy
            .record_activity_at(&principal.id.0, Utc::now() - Duration::hours(5))
            .await;
        let rested = CronEngine::new(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().to_path_buf(),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            sleepy,
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        assert!(!rested.quiet_tick(&held).await.unwrap());
    }

    async fn manager_config(principal: &crate::principal::Principal) -> PrincipalConfig {
        principal.config.read().await.clone()
    }

    /// An `Idle` job fires once per idle stretch: after two hours
    /// without anyone talking to the principal it runs, a second check
    /// does not run it again, and new activity re-arms it. The job keys
    /// on the DID while activity keys on the runtime id. The test picks
    /// each `now` and awaits the run itself, so no step waits on the
    /// clock or on a detached task.
    #[tokio::test(flavor = "multi_thread")]
    async fn idle_job_fires_once_per_idle_stretch() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "dozy").await;
        let idle = Arc::new(IdleDetector::new());
        let now = Utc::now();
        idle.record_activity_at(&principal.id.0, now - Duration::hours(2))
            .await;
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = CronScheduler::new(resolver.cron_schedule("dozy")).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::clone(&idle),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        let job = CronJob {
            id: "nap".to_string(),
            name: "idle-check-in".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Idle { minutes: 60 },
            action: CronJobAction::Send {
                message: "Anything to follow up on?".to_string(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() + Duration::days(36500),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        let finished_runs = || {
            scheduler
                .get_run_history(&job.id, 10)
                .unwrap()
                .into_iter()
                .filter(|r| r.finished_at.is_some())
                .count()
        };
        let due_at = |at| {
            let engine = engine.clone();
            async move {
                engine
                    .due_idle_jobs(at)
                    .await
                    .into_iter()
                    .map(|j| j.id)
                    .collect::<Vec<_>>()
            }
        };

        // Idle for two hours: the job is due and runs.
        let due = engine.due_idle_jobs(now).await;
        assert_eq!(due.len(), 1, "one idle job due");
        engine.execute_job(due[0].clone()).await.unwrap();
        assert_eq!(finished_runs(), 1);
        let ran = scheduler
            .get_job(&job.id)
            .unwrap()
            .unwrap()
            .last_run
            .expect("the run is recorded");

        // Same idle stretch, even hours later: no second run.
        assert!(
            due_at(ran + Duration::hours(3)).await.is_empty(),
            "same idle stretch: no second run"
        );

        // Someone spoke after the run: not due until quiet for an hour
        // again, then it runs once more.
        let spoke = ran + Duration::seconds(1);
        idle.record_activity_at(&principal.id.0, spoke).await;
        assert!(due_at(spoke + Duration::minutes(30)).await.is_empty());
        assert_eq!(due_at(spoke + Duration::hours(2)).await, ["nap"]);
        drop(principal);
    }

    /// Direct unit test for the cron reconciler: a synthetic
    /// "running" CronRun whose `output` matches a real entry in the
    /// AsyncTaskRegistry with a terminal status must be finalized
    /// and the parent job's `last_status` updated.
    #[tokio::test]
    async fn test_reconcile_running_runs_finalizes_known_task() {
        let tmp = TempDir::new().unwrap();
        // Phase A: per-principal cron DB lives at the typed path
        // under the principal's Local tier. Build a resolver to
        // derive the canonical location.
        let cron_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(cron_resolver.cron_schedule("crony")).unwrap());

        // Seed a SpawnTool job and a corresponding "running" run row.
        let job = CronJob {
            id: "job-recon".to_string(),
            name: "recon-job".to_string(),
            principal_id: PrincipalId("crony".to_string()),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "Agent".to_string(),
                tool_params: serde_json::json!({"prompt": "ping"}),
                wake_on_completion: Some(false),
                timeout_secs: Some(7200),
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() + Duration::minutes(5),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        let run = CronRun {
            id: "run-recon".to_string(),
            job_id: job.id.clone(),
            started_at: Utc::now(),
            finished_at: None,
            status: "running".to_string(),
            output: Some("shell:abc".to_string()),
            error: None,
        };
        scheduler.record_run(&run).unwrap();

        // Pre-mark `last_status = "running"` so we can see the
        // reconciler update it.
        scheduler.set_job_last_status(&job.id, "running").unwrap();

        // The owning principal's task registry holds a terminal entry for
        // `shell:abc`.
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        let owner_registry = tooling.task_registry_for(&PrincipalId("crony".into()));
        let mut entry = crate::async_exec::executor::registry::AsyncTaskEntry::new(
            "shell:abc".to_string(),
            "Bash".to_string(),
            serde_json::json!({"command": "echo done"}),
            "session_worker_1".to_string(),
            AsyncToolConfig::default(),
        );
        entry.set_result(serde_json::json!("done"));
        owner_registry.write().await.register(entry);
        // Mark the entry as Completed so reconcile treats it as terminal.
        owner_registry.write().await.update_status(
            &"shell:abc".to_string(),
            AsyncTaskStatus::Completed {
                result: ToolResult::success(serde_json::json!("done")),
            },
        );

        // Phase A: build a resolver pointing at the test tmp so the
        // engine derives per-principal schedule files at
        // `<tmp>/pekos/{name}/local/cron/...`.
        let cron_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let engine = CronEngine::new(
            cron_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            None,
            Arc::downgrade(&tooling),
        );
        // Phase A: the engine no longer holds a single global
        // scheduler; install the test's scheduler into the engine's
        // per-principal cache so the reconciler can find it.
        engine
            .install_scheduler_for_test(&PrincipalId("crony".into()), scheduler.clone())
            .await;

        let n = engine.reconcile_running_runs().await.unwrap();
        assert_eq!(n, 1, "expected exactly one finalized run");

        let updated = scheduler.get_run_history(&job.id, 10).unwrap();
        let run = updated
            .iter()
            .find(|r| r.id == "run-recon")
            .expect("run row should still be present");
        assert_eq!(run.status, "success");
        assert!(run.finished_at.is_some());
        // The output is the JSON-serialized form of the value the executor
        // produced — a JSON string `"done"` serializes to `\"done\"`.
        let output = run.output.as_deref().unwrap_or_default();
        assert!(
            output.contains("done"),
            "expected output to mention 'done', got {output:?}"
        );

        // And the job's last_status is updated without bumping run_count
        // (run_count remains 0 because we used the helper, not
        // update_job_after_run).
        let updated_job = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(updated_job.last_status.as_deref(), Some("success"));
        assert_eq!(updated_job.run_count, 0);
    }

    /// When the AsyncTaskRegistry no longer holds the task (e.g. the
    /// janitor already cleaned it up), finalization must report an
    /// unknown/partial outcome rather than inventing success.
    #[tokio::test]
    async fn test_reconcile_finalizes_when_task_disappeared() {
        let tmp = TempDir::new().unwrap();
        // Phase A: per-principal cron DB lives at the typed path
        // under the principal's Local tier.
        let cron_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(cron_resolver.cron_schedule("crony")).unwrap());

        let job = CronJob {
            id: "job-vanished".to_string(),
            name: "vanished".to_string(),
            principal_id: PrincipalId("crony".to_string()),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "Bash".to_string(),
                tool_params: serde_json::json!({}),
                wake_on_completion: Some(false),
                timeout_secs: Some(7200),
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() + Duration::minutes(5),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        // A persisted task id with no matching in-memory registry entry.
        scheduler
            .record_run(&CronRun {
                id: "run-vanish".to_string(),
                job_id: job.id.clone(),
                started_at: Utc::now(),
                finished_at: None,
                status: "running".to_string(),
                output: Some("ghost:gone".to_string()),
                error: None,
            })
            .unwrap();

        // Phase A: build a path resolver pointing at the test's
        // tmp dir so the cron engine derives per-principal schedule
        // files at `<tmp>/pekos/{name}/local/cron/...`.
        let cron_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let engine = CronEngine::new(
            cron_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            None,
            std::sync::Weak::new(),
        );
        // Phase A: the engine no longer holds a single global
        // scheduler; install the test's scheduler into the engine's
        // per-principal cache so the reconciler can find it.
        engine
            .install_scheduler_for_test(&PrincipalId("crony".into()), scheduler.clone())
            .await;

        let n = engine.reconcile_running_runs().await.unwrap();
        assert_eq!(n, 1);

        let updated = scheduler.get_run_history(&job.id, 10).unwrap();
        let run = updated
            .iter()
            .find(|r| r.id == "run-vanish")
            .expect("run should still be present");
        assert_eq!(run.status, "failed", "absence is not completion evidence");
        assert!(run.finished_at.is_some());
        assert_eq!(run.output.as_deref(), Some("ghost:gone"));
        assert!(run.error.as_deref().unwrap().contains("outcome unknown"));
        let updated_job = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(updated_job.last_status.as_deref(), Some("failed"));
        assert_eq!(updated_job.consecutive_failures, 1);
        assert_eq!(updated_job.next_run, job.next_run);
        assert_eq!(engine.reconcile_running_runs().await.unwrap(), 0);
    }

    /// Recursively find a file by exact file name under `dir`.
    fn find_file_named(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find_file_named(&path, name) {
                    return Some(found);
                }
            } else if entry.file_name() == name {
                return Some(path);
            }
        }
        None
    }

    /// Phase 7 helper: the owner peer's standing child session id
    /// (the `/user-test-owner` child of the trunk), resolved find-only
    /// from the principal's sessions dir.
    async fn owner_child_id(
        principal: &Arc<crate::principal::Principal>,
        peer: &ActorRef,
    ) -> Option<String> {
        let mut mgr = peko_session::manager::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir().clone());
        let metas = mgr.list_all_sessions(false).await.ok()?;
        crate::principal::peer_children::find_peer_child(&metas, peer)
    }

    /// Phase 7 (sprint 2): a `Send` cron job (default target) fires its
    /// turn into the principal's TRUNK session `root:self` — the
    /// `root:cron:{owner}` session is retired. The cron engine is now
    /// silent to the user (PR-B, 2026-08-21): the agent owns
    /// user-facing communication via `ChannelSend`, and the cron
    /// engine does NOT cross-post the reply into the owner's standing
    /// peer child or the user's DM channel. The trunk JSONL still
    /// carries the agent's full transcript (engine context), and the
    /// run lands in `CronRun` history (operator-facing).
    #[tokio::test(flavor = "multi_thread")]
    async fn test_send_job_fires_into_trunk_and_is_silent_to_user() {
        let tmp = TempDir::new().unwrap();

        // Principal manager with a mock resolver; two queued texts:
        // one for the conversational turn, one for the cron turn.
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");

        let catalog_path = tmp.path().join("models.toml");
        let (resolver, adapter) = LlmResolver::mock(MockAdapter::new(), catalog_path).await;
        adapter.queue_text("conversational reply");
        adapter.queue_text("cron turn reply");
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(resolver),
        );

        let workspace = tmp.path().join("pekos");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let principal = create_test_principal(&manager, &workspace, "crony").await;

        let owner = ActorRef::User("test-owner".into());

        // 1. A conversational (CLI) turn creates the owner's standing
        //    peer child.
        manager
            .receive_streaming(
                principal.id.clone(),
                owner.clone(),
                "hello there".to_string(),
                ChannelContext {
                    kind: ChannelKind::Cli,
                    streaming: false,
                },
                Box::new(|_| {}),
                None,
            )
            .await
            .expect("conversational turn should succeed");

        // 2. A due Send job (DEFAULT target) fires a trunk turn.
        let engine_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler =
            Arc::new(CronScheduler::new(engine_resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            engine_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        let job = CronJob {
            id: "job-iso".to_string(),
            name: "test-job".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::Send {
                message: "cron tick payload".to_string(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        assert_eq!(run_due_jobs(&engine).await, 1);
        let runs = scheduler.get_run_history(&job.id, 10).unwrap();

        // Exactly ONE run row, closed as success (F3: no duplicate
        // start/completion rows).
        assert_eq!(runs.len(), 1, "expected a single run row, got: {runs:?}");
        assert_eq!(runs[0].status, "success");
        assert!(runs[0].finished_at.is_some());

        // The cron turn ran in the TRUNK session.
        let trunk_path = find_file_named(
            tmp.path(),
            &format!("{}.jsonl", peko_session::SessionId::from("root:self")),
        )
        .expect("trunk session JSONL should exist");
        let trunk_jsonl = std::fs::read_to_string(&trunk_path).unwrap();
        assert!(
            trunk_jsonl.contains("cron tick payload"),
            "trunk session should contain the cron turn, got: {trunk_jsonl}"
        );
        assert!(
            trunk_jsonl.contains("cron turn reply"),
            "trunk session should contain the turn's reply, got: {trunk_jsonl}"
        );
        // PR-B: the cron engine no longer cross-posts anything — the
        // dispatcher's `[notify]` self-view line is gone too (it was a
        // side effect of `deliver_note` calling `messenger.deliver_note`,
        // which is no longer invoked).
        assert!(
            !trunk_jsonl.contains("[notify]"),
            "trunk session must NOT carry a cron note-delivery self-view line, got: {trunk_jsonl}"
        );

        // The owner's peer child holds ONLY the human turn from the
        // conversational reply — the cron engine's reply is silent
        // (PR-B, 2026-08-21). The agent is responsible for any
        // user-facing communication via `ChannelSend`.
        let child_id = owner_child_id(&principal, &owner)
            .await
            .expect("owner peer child should exist");
        let conv_path = find_file_named(tmp.path(), &format!("{child_id}.jsonl"))
            .expect("owner child session JSONL should exist");
        let conv_jsonl = std::fs::read_to_string(&conv_path).unwrap();
        assert!(
            conv_jsonl.contains("hello there"),
            "owner child should contain the human turn"
        );
        assert!(
            !conv_jsonl.contains("⏰ [cron job 'test-job' fired]"),
            "owner child must NOT contain a cron-fired note (PR-B silence), got: {conv_jsonl}"
        );
        assert!(
            !conv_jsonl.contains("cron turn reply"),
            "owner child must NOT contain the cron turn's reply text (PR-B silence), got: {conv_jsonl}"
        );
        assert!(
            !conv_jsonl.contains("cron tick payload"),
            "cron message must NOT leak into the owner child session"
        );

        // Retired session ids are never created.
        assert!(
            find_file_named(tmp.path(), "root:cron:user:test-owner.jsonl").is_none(),
            "the per-owner cron session is retired — it must never be created"
        );
        assert!(
            find_file_named(tmp.path(), "root:user:test-owner.jsonl").is_none(),
            "the per-peer root session is retired — it must never be created"
        );

        drop(principal);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn principal_capacity_refuses_cron_agent_and_trunk_turns() {
        let tmp = TempDir::new().unwrap();
        let core = crate::tools::runtime::ToolingRuntime::standalone();
        let paths = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let (resolver, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                paths,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(core.clone())
            .with_resolver(resolver),
        );
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "limited-cron").await;
        principal.config.write().await.governance.max_running_agents =
            std::num::NonZeroUsize::new(1).unwrap();
        tokio::fs::create_dir_all(principal.workspace_path.join("roles"))
            .await
            .unwrap();
        tokio::fs::write(
            principal.workspace_path.join("roles/worker.md"),
            "---\nname: worker\ndescription: test worker\n---\nComplete the task.",
        )
        .await
        .unwrap();
        let pool = core.agent_runs().for_principal(&principal.id);
        let parent = pool.try_acquire().unwrap();
        let paths = PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(paths.cron_schedule("limited-cron")).unwrap());
        let engine = CronEngine::new(
            paths,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager),
            Arc::downgrade(&core),
        );
        let mut job = CronJob {
            id: "capacity-agent".into(),
            name: "capacity-agent".into(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "Agent".into(),
                tool_params: serde_json::json!({"prompt": "work", "role": "worker", "path": "scheduled-worker"}),
                wake_on_completion: Some(false),
                timeout_secs: Some(10),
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
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();
        engine.execute_job(job.clone()).await.unwrap();
        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        assert_eq!(runs[0].status, "failed");
        assert!(runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("ConcurrentLimitExceeded"));
        assert!(runs[0].error.as_deref().unwrap().contains("Try again"));
        assert!(scheduler.get_job(&job.id).unwrap().unwrap().enabled);
        assert!(adapter.recorded_requests().is_empty());
        assert_eq!(pool.active(), 1);
        // Cron Send starts an actual trunk agent run and shares the same pool.
        job.id = "capacity-trunk".into();
        job.action = CronJobAction::Send {
            message: "work".into(),
            target: Some("trunk".into()),
            model: None,
            when: None,
        };
        scheduler.add_job(&job).unwrap();
        engine.execute_job(job.clone()).await.unwrap();
        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        assert_eq!(runs[0].status, "failed");
        assert!(runs[0]
            .error
            .as_deref()
            .or(runs[0].output.as_deref())
            .unwrap()
            .contains("Try again"));
        assert!(adapter.recorded_requests().is_empty());
        assert_eq!(pool.active(), 1);
        drop(parent);
        assert_eq!(pool.active(), 0);
    }

    /// Phase 7 (2026-08-17): `target = "trunk"` stays accepted and is
    /// the SAME route as the default — the turn fires into the
    /// principal's trunk session `root:self`. PR-B (2026-08-21) makes
    /// the cron engine silent to the user, so unlike the previous
    /// Phase-3 behavior the owner child does NOT receive a cross-post
    /// note. The agent owns any user-facing communication via
    /// `ChannelSend`.
    ///
    /// `#[serial]` because the principal-manager tests mutate the
    /// process-global `PEKO_HOME` (identity key storage root); running
    /// concurrently with them makes principal DID resolution fail
    /// mid-test.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn test_send_job_explicit_trunk_target_matches_default() {
        let tmp = TempDir::new().unwrap();

        // Principal manager with a mock resolver; two queued texts:
        // one for the conversational turn, one for the trunk turn.
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");

        let catalog_path = tmp.path().join("models.toml");
        let (resolver, adapter) = LlmResolver::mock(MockAdapter::new(), catalog_path).await;
        adapter.queue_text("conversational reply");
        adapter.queue_text("trunk turn reply");
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(resolver),
        );

        let workspace = tmp.path().join("pekos");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let principal = create_test_principal(&manager, &workspace, "crony").await;
        let owner = ActorRef::User("test-owner".into());

        // 1. A conversational (CLI) turn creates the owner's standing
        //    peer child — so the note cross-post has somewhere to
        //    land.
        manager
            .receive_streaming(
                principal.id.clone(),
                owner.clone(),
                "hello there".to_string(),
                ChannelContext {
                    kind: ChannelKind::Cli,
                    streaming: false,
                },
                Box::new(|_| {}),
                None,
            )
            .await
            .expect("conversational turn should succeed");

        // 2. A due trunk-targeted Send job fires.
        let engine_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler =
            Arc::new(CronScheduler::new(engine_resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            engine_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        let job = CronJob {
            id: "job-trunk".to_string(),
            name: "self-upkeep".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::Send {
                message: "organize your memory".to_string(),
                target: Some("trunk".to_string()),
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        assert_eq!(run_due_jobs(&engine).await, 1);
        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        assert_eq!(runs.len(), 1, "expected a single run row, got: {runs:?}");
        assert_eq!(runs[0].status, "success");
        assert!(runs[0].finished_at.is_some());

        // The turn ran in the trunk session.
        let trunk_path = find_file_named(
            tmp.path(),
            &format!("{}.jsonl", peko_session::SessionId::from("root:self")),
        )
        .expect("trunk session JSONL should exist");
        let trunk_jsonl = std::fs::read_to_string(&trunk_path).unwrap();
        assert!(
            trunk_jsonl.contains("organize your memory"),
            "trunk session should contain the cron payload, got: {trunk_jsonl}"
        );
        assert!(
            trunk_jsonl.contains("trunk turn reply"),
            "trunk session should contain the turn's reply"
        );

        // No per-owner cron session was created.
        assert!(
            find_file_named(tmp.path(), "root:cron:user:test-owner.jsonl").is_none(),
            "the per-owner cron session is retired — it must never be created"
        );

        // The owner's peer child holds ONLY the human turn — the cron
        // engine is silent (PR-B, 2026-08-21). The agent is responsible
        // for any user-facing communication via `ChannelSend`.
        let child_id = owner_child_id(&principal, &owner)
            .await
            .expect("owner peer child should exist");
        let conv_path = find_file_named(tmp.path(), &format!("{child_id}.jsonl"))
            .expect("owner child session JSONL should exist");
        let conv_jsonl = std::fs::read_to_string(&conv_path).unwrap();
        assert!(
            conv_jsonl.contains("hello there"),
            "owner child should contain the human turn"
        );
        assert!(
            !conv_jsonl.contains("⏰ [cron job 'self-upkeep' fired]"),
            "owner child must NOT contain a cron-fired note (PR-B silence), got: {conv_jsonl}"
        );
        assert!(
            !conv_jsonl.contains("trunk turn reply"),
            "owner child must NOT contain the cron turn's reply text (PR-B silence), got: {conv_jsonl}"
        );
        assert!(
            !conv_jsonl.contains("organize your memory"),
            "trunk payload must NOT leak into the owner child session"
        );

        drop(principal);
    }

    /// F3 regression (2026-08-07 field test): a one-shot
    /// (`delete_after_run`) SpawnTool job must be reaped after its fire
    /// even though the fire path returns "failed" (here: no
    /// `ToolingRuntime`, so the spawn refuses immediately). The old
    /// `status == "success"` gate parked such jobs on the 100-year
    /// sentinel forever.
    #[tokio::test]
    async fn test_one_shot_spawn_tool_job_reaped_after_failed_fire() {
        let tmp = TempDir::new().unwrap();
        let engine_resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler =
            Arc::new(CronScheduler::new(engine_resolver.cron_schedule("crony")).unwrap());
        // No ToolingRuntime (Weak::new) and no PrincipalManager: the
        // spawn refuses immediately with "failed".
        let engine = CronEngine::new(
            engine_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            None,
            std::sync::Weak::new(),
        );

        let job = CronJob {
            id: "job-one-shot".to_string(),
            name: "one-shot".to_string(),
            principal_id: PrincipalId("crony".to_string()),
            schedule: peko_cron::ScheduleKind::At {
                // `add_job` validates `at` is in the future; `next_run`
                // (what the poll loop keys on) is separately in the past
                // so the job is due immediately.
                at: (Utc::now() + Duration::hours(1)).to_rfc3339(),
            },
            action: CronJobAction::SpawnTool {
                tool_name: "Bash".to_string(),
                tool_params: serde_json::json!({"command": "true"}),
                wake_on_completion: Some(false),
                timeout_secs: Some(60),
            },
            delete_after_run: true,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();
        // No PrincipalManager in this test: install the scheduler into
        // the engine's cache so `all_schedulers` (test fallback path)
        // can see it.
        engine
            .install_scheduler_for_test(&PrincipalId("crony".into()), scheduler.clone())
            .await;

        assert_eq!(run_due_jobs(&engine).await, 1);
        assert!(
            scheduler.get_job(&job.id).unwrap().is_none(),
            "one-shot job must be reaped after its fire regardless of status"
        );
        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        assert_eq!(runs.len(), 1, "exactly one run row, got: {runs:?}");
        assert_eq!(runs[0].status, "failed");
        assert!(runs[0].finished_at.is_some());
    }

    /// Minimal stub tool so `dispatch_tool` can resolve a tool instance
    /// for the wake-attribution test below.
    struct CronStubTool;

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for CronStubTool {
        fn name(&self) -> &str {
            "cron_stub"
        }
        fn description(&self) -> String {
            "stub tool for cron wake-attribution tests".to_string()
        }
        async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({"ok": true}))
        }
    }

    struct CronGatedStubTool {
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for CronGatedStubTool {
        fn name(&self) -> &str {
            "cron_gated_stub"
        }
        fn description(&self) -> String {
            "controlled native cron dispatch, no model calls".into()
        }
        async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.started.notify_one();
            self.release.notified().await;
            Ok(serde_json::json!({"ok": true}))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_interval_coalesces_native_dispatch_and_catches_up_once() {
        let tmp = TempDir::new().unwrap();
        let resolver = PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        // No global tooling injection and no agent turns: the test dispatches
        // an actual gated builtin through the engine and async executor.
        let (llm_resolver, _) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                resolver.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm_resolver),
        );
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let core = crate::tools::runtime::ToolingRuntime::standalone();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        core.catalog()
            .register(
                Arc::new(CronGatedStubTool {
                    started: started.clone(),
                    release: release.clone(),
                    calls: calls.clone(),
                }),
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;
        let obs = Arc::new(Observability::new("daemon"));
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            obs.clone(),
            Some(manager),
            Arc::downgrade(&core),
        );
        let mut job = recovery_job(PrincipalId::from_did(&principal.did().await));
        job.id = "gated-interval".into();
        job.action = CronJobAction::SpawnTool {
            tool_name: "cron_gated_stub".into(),
            tool_params: serde_json::json!({}),
            wake_on_completion: Some(false),
            timeout_secs: Some(10),
        };
        // A fixed overdue anchor exercises completion after a slot boundary
        // without sleeping for a real minute. It covers late admission as well
        // as overrun advancement; the boundary arithmetic has a separate test.
        job.next_run = Utc::now() - Duration::milliseconds(60_759);
        scheduler.add_job(&job).unwrap();
        let first_engine = engine.clone();
        let first_job = job.clone();
        let first = tokio::spawn(async move { first_engine.execute_job(first_job).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        engine.execute_job(job.clone()).await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(scheduler.get_run_history(&job.id, 10).unwrap().len(), 1);
        assert_eq!(
            scheduler.get_job(&job.id).unwrap().unwrap().next_run,
            job.next_run
        );
        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), first)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        // The run finished past the next slot and succeeded, so it
        // catches up once at that slot, which is already due.
        let updated = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(updated.run_count, 1);
        assert_eq!(updated.last_status.as_deref(), Some("success"));
        assert_eq!(updated.next_run, job.next_run + Duration::seconds(60));
        let due = scheduler.due_jobs(Utc::now()).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, job.id);
        let audit = obs.get_audit_log(50).await;
        let result = audit
            .iter()
            .find(|e| e.event_type == "cron.result")
            .unwrap();
        assert_eq!(result.details["skipped_interval_slots"], 0);
        assert_eq!(result.details["catch_up"], true);
        assert_eq!(
            result.details["scheduled_at"],
            serde_json::json!(job.next_run)
        );
        assert_eq!(
            result.details["next_run_at"],
            serde_json::json!(updated.next_run)
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Failing counterpart of `CronStubTool` — models the 2026-09-06
    /// live bug's `ChannelSend` with a bad channel id: the dispatch
    /// itself succeeds, the tool body errors.
    struct CronFailingStubTool;

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for CronFailingStubTool {
        fn name(&self) -> &str {
            "cron_fail_stub"
        }
        fn description(&self) -> String {
            "stub tool that always fails".to_string()
        }
        async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            anyhow::bail!("unknown channel 'chan_missing' (bad channel id)")
        }
    }

    /// Phase 3b (2026-08-15): a SpawnTool job with
    /// `wake_on_completion=true` posts its completion steer into the
    /// principal's TRUNK inbox (`root:self`) — NOT the owner's
    /// conversational root inbox (`root:{owner}`). PEKO.md §K: cron
    /// Send (target="trunk") and SpawnTool wakes must both target the
    /// principal's root; two "roots" for one PEKO is a contract
    /// violation. The test principal has no live trunk run, which also
    /// pins the no-active-run behavior: `InboxRegistry::get_or_create`
    /// creates the inbox on demand and the message waits there.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_spawn_tool_wake_posts_to_trunk_inbox() {
        let tmp = TempDir::new().unwrap();
        // Build the manager WITHOUT `runtime injection` (unlike
        // `setup_principal_manager`): this test never runs an agentic
        // turn — `run_spawn_tool_job` only reads the principal config
        // and dispatches through the `ToolingRuntime` passed to the
        // engine — so it must not replace the process-wide core that
        // parallel agentic-loop tests register hooks on (test-build
        // `runtime injection` overwrites the global; pre-existing race
        // surfaced in
        // `after_agent_hook_fires_from_loop_with_agent_name_and_did`).
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        // One inbox registry, shared by the manager and the drain below,
        // as in the daemon.
        let registry = crate::async_exec::executor::standalone_inbox_registry();
        let catalog_path = tmp.path().join("models.toml");
        let (llm_resolver, _adapter) = LlmResolver::mock(MockAdapter::new(), catalog_path).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                Arc::clone(&registry),
            )
            .with_resolver(llm_resolver),
        );
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "crony").await;
        // ADR-066 P2: no capability gate — the stub tool executes by
        // presence. The engine now awaits the tool's outcome, and this
        // test wants the success path.

        // Executor wired to an inbox registry the test can inspect.

        // ToolingRuntime with the stub tool registered through the
        // built-in adapter so the F37 funnel resolves an execution
        // handler (bare `insert_tool_instance` only fills the
        // side-table; the hook dispatch would return "not available").
        let core = crate::tools::runtime::ToolingRuntime::standalone();
        core.catalog()
            .register(
                Arc::new(CronStubTool),
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;

        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(manager.clone()),
            Arc::downgrade(&core),
        );

        let job = CronJob {
            id: "job-wake-trunk".to_string(),
            name: "wake-trunk".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "cron_stub".to_string(),
                tool_params: serde_json::json!({}),
                wake_on_completion: Some(true),
                timeout_secs: Some(60),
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
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };

        // The engine now awaits the tool's outcome, so the stub has
        // completed by the time the call returns; the task id comes
        // from the executor registry (the receipt is no longer
        // returned — the run's terminal status is).
        let (status, _output, _error) = engine.run_spawn_tool_job(&job).await.unwrap();
        assert_eq!(status, "success");
        // The fired task lives in the owning principal's registry.
        let tasks = core
            .task_registry_for(&principal.id)
            .read()
            .await
            .list_tasks(None);
        let task_id = tasks
            .first()
            .map(|t| t.task_id.clone())
            .expect("the dispatched task is registered in the principal's registry");
        assert_eq!(tasks[0].config.principal_id, principal.id);
        assert_eq!(
            tasks[0].config.compartment,
            peko_tools_core::Compartment::Internal
        );

        // Poll for the steer message to land in the trunk inbox: the
        // executor pushes it from its own task just after the status
        // turns terminal, and the inbox has no way to await a push. The
        // budget is far above a loaded runner's delay; it only bounds a
        // broken wake.
        let trunk_key = peko_session::inbox_key(
            &principal.id.0,
            &crate::principal::routers::root::trunk_session_id(),
        );
        for _ in 0..3000 {
            let trunk_inbox = registry.get_or_create(&trunk_key).await;
            if !trunk_inbox.is_empty().await {
                let items = trunk_inbox.drain_all().await;
                assert_eq!(
                    items.len(),
                    1,
                    "expected exactly one steer message in the trunk inbox"
                );
                match &items[0] {
                    peko_session::AsyncInboxItem::Steering(s) => {
                        assert!(s.content.contains("wake-trunk"));
                        assert!(s.content.contains(&task_id));
                    }
                    other => panic!("expected AsyncInboxItem::Steering, got {other:?}"),
                }

                // The owner's peer-child inbox must stay empty —
                // pre-3b the steer landed in the owner's
                // conversational inbox instead of the trunk's. (No
                // peer child exists in this test — nothing was ever
                // sent — so any non-trunk inbox key stays empty; the
                // trunk assertion above is the load-bearing one.)
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for steer message in {trunk_key} inbox");
    }

    /// Regression test for the 2026-09-06 live bug: a SpawnTool cron
    /// job whose tool fails (here: a `ChannelSend`-style bad channel
    /// id, stubbed) must be awaited by the engine and land in history
    /// as "failed" WITH the error string — plus a `cron.result` audit
    /// event carrying that error — instead of the placeholder
    /// "running" row that silently vanished.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_spawn_tool_failure_records_failed_with_error() {
        let tmp = TempDir::new().unwrap();
        // Same manager-without-global-core setup as the wake test
        // above: `run_spawn_tool_job` dispatches through the
        // `ToolingRuntime` handed to the engine, not the process-global.
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let catalog_path = tmp.path().join("models.toml");
        let (llm_resolver, _adapter) = LlmResolver::mock(MockAdapter::new(), catalog_path).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm_resolver),
        );
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "crony").await;
        // Grant the tool catalog so the F37 gate lets the stub run and
        // the failure comes from the tool body, not the gate.

        let core = crate::tools::runtime::ToolingRuntime::standalone();
        core.catalog()
            .register(
                Arc::new(CronFailingStubTool),
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;

        let obs = Arc::new(Observability::new("daemon"));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            obs.clone(),
            Some(manager.clone()),
            Arc::downgrade(&core),
        );

        let job = CronJob {
            id: "job-fail".to_string(),
            name: "failing-spawn".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "cron_fail_stub".to_string(),
                tool_params: serde_json::json!({}),
                wake_on_completion: Some(false),
                timeout_secs: Some(60),
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        // The engine awaits the tool outcome, so once `execute_job`
        // returns the run row must be final — no polling.
        engine.execute_job(job.clone()).await.unwrap();

        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        assert_eq!(runs.len(), 1, "exactly one run row, got: {runs:?}");
        assert_eq!(runs[0].status, "failed");
        assert!(runs[0].finished_at.is_some());
        let error = runs[0].error.as_deref().unwrap_or_default();
        assert!(
            error.contains("bad channel id"),
            "run error must carry the tool failure, got: {error:?}"
        );

        // Job-level bookkeeping reflects the failure too.
        let updated = scheduler.get_job(&job.id).unwrap().unwrap();
        assert_eq!(updated.last_status.as_deref(), Some("failed"));
        assert_eq!(updated.consecutive_failures, 1);
        // It finished past its next slot, but a failure does not catch
        // up: the job waits for the next future slot.
        assert!(updated.next_run > Utc::now());
        assert!(scheduler.due_jobs(Utc::now()).unwrap().is_empty());

        // The `cron.result` audit event carries the real status + error.
        let audit = obs.get_audit_log(50).await;
        let result_event = audit
            .iter()
            .find(|e| e.event_type == "cron.result")
            .expect("cron.result audit event must exist");
        assert_eq!(result_event.details["status"], "failed");
        assert!(
            result_event.details["error"]
                .as_str()
                .unwrap_or_default()
                .contains("bad channel id"),
            "audit error must carry the tool failure, got: {:?}",
            result_event.details
        );

        drop(principal);
    }

    /// Models a cron `Agent` fire whose previous child run outlived its
    /// job's timeout: the resume is refused as in flight.
    struct CronBusyStubTool;

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for CronBusyStubTool {
        fn name(&self) -> &str {
            "cron_busy_stub"
        }
        fn description(&self) -> String {
            "stub tool whose target session is still running".to_string()
        }
        async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            Err(crate::session::ownership::err_run_active("/worker"))
        }
    }

    /// A fire that finds the job's previous work still in flight is
    /// coalesced as `skipped`: it neither counts toward the retry budget
    /// nor disables the job. Before, three of these after one slow
    /// provider call disabled a healthy worker (peko-benchmark
    /// `docs/RESPONSIBILITY_MASTER_RERUN2_MIMO_2026-10-20.md`).
    #[tokio::test(flavor = "multi_thread")]
    async fn test_spawn_tool_in_flight_collision_is_skipped_not_failed() {
        let tmp = TempDir::new().unwrap();
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let (llm_resolver, _adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver,
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm_resolver),
        );
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let core = crate::tools::runtime::ToolingRuntime::standalone();
        core.catalog()
            .register(
                Arc::new(CronBusyStubTool),
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;
        let obs = Arc::new(Observability::new("daemon"));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            obs,
            Some(manager.clone()),
            Arc::downgrade(&core),
        );
        let mut job = recovery_job(PrincipalId::from_did(&principal.did().await));
        job.id = "busy-worker".into();
        job.action = CronJobAction::SpawnTool {
            tool_name: "cron_busy_stub".to_string(),
            tool_params: serde_json::json!({}),
            wake_on_completion: Some(false),
            timeout_secs: Some(60),
        };
        // One real failure would already disable it.
        job.max_retries = Some(1);
        scheduler.add_job(&job).unwrap();

        engine.execute_job(job.clone()).await.unwrap();

        let runs = scheduler.get_run_history(&job.id, 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, peko_cron::SKIPPED_STATUS);
        assert!(runs[0]
            .error
            .as_deref()
            .is_some_and(crate::session::ownership::is_run_active_message));
        let updated = scheduler.get_job(&job.id).unwrap().unwrap();
        assert!(updated.enabled, "a coalesced fire must not disable the job");
        assert_eq!(updated.consecutive_failures, 0);
        assert_eq!(
            updated.last_status.as_deref(),
            Some(peko_cron::SKIPPED_STATUS)
        );
        assert!(updated.next_run > Utc::now());
        drop(principal);
    }

    /// PR 2: `execute_job_for_id` finds the owning principal's
    /// scheduler, returns a fresh `run_id`, and actually fires the
    /// job (a closed success row appears in the run history).
    #[tokio::test]
    async fn execute_job_for_id_fires_job_for_loaded_principal() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "crony").await;

        let idle = Arc::new(IdleDetector::new());
        let obs = Arc::new(Observability::new("daemon"));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            idle,
            obs,
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        // No jobs registered yet — install the scheduler so the
        // engine can find the job after the manual trigger.
        engine
            .install_scheduler_for_test(
                &PrincipalId::from_did(&principal.did().await),
                scheduler.clone(),
            )
            .await;

        let job = peko_cron::CronJob {
            id: "job-abc".to_string(),
            name: "manual-target".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::SpawnTool {
                tool_name: "Bash".to_string(),
                tool_params: serde_json::json!({"command": "true"}),
                wake_on_completion: Some(false),
                timeout_secs: Some(60),
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() + Duration::hours(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        // Manual trigger returns a non-empty run_id immediately.
        let owner = PrincipalId::from_did(&principal.did().await);
        let (run_id, execution) = engine.trigger_job(&owner, "job-abc").await.unwrap();
        assert!(!run_id.is_empty());

        // And the work actually happens: wait for the spawned execution.
        // Sprint 7 Commit D: the original assertion was `status == "success"`
        // (Notify was a no-tool-call delivery). SpawnTool jobs run through
        // `AsyncExecutor` → `ToolingRuntime` → `ToolRuntime` which this test
        // intentionally does not bootstrap, so the job lands on `"failed"`.
        // The plumbing being verified here is `execute_job_for_id` itself —
        // any terminal status other than "running" proves the job fired.
        execution.expect("a fresh trigger spawns").await.unwrap();
        let runs = scheduler.get_run_history("job-abc", 10).unwrap();
        assert_eq!(
            runs.len(),
            1,
            "manual trigger must produce exactly one run row, got: {runs:?}"
        );
        assert_ne!(
            runs[0].status, "running",
            "manual trigger must reach a terminal status, got: {runs:?}"
        );
        assert!(runs[0].finished_at.is_some());
        assert_eq!(
            runs[0].id, run_id,
            "returned trigger ID must identify its persisted run"
        );

        // Two admissions (including through engine clones) must share one
        // persisted open run, rather than returning an unexecuted phantom id.
        let clone = engine.clone();
        let (first, second) = tokio::join!(engine.reserve_run(&job), clone.reserve_run(&job));
        let (first, first_admitted) = first.unwrap();
        let (second, second_admitted) = second.unwrap();
        assert_eq!(first.id, second.id);
        assert_ne!(first_admitted, second_admitted);
        assert_eq!(scheduler.list_running_runs().unwrap().len(), 1);
        assert_eq!(
            engine.execute_job_for_id(&owner, "job-abc").await.unwrap(),
            first.id
        );
        assert_eq!(scheduler.get_run_history("job-abc", 10).unwrap().len(), 2);

        drop(principal);
    }

    /// PR 2: `execute_job_for_id` errors when the principal's schedule
    /// has no such job.
    #[tokio::test]
    async fn execute_job_for_id_returns_error_for_unknown_job() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "crony").await;

        let idle = Arc::new(IdleDetector::new());
        let obs = Arc::new(Observability::new("daemon"));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let _scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            idle,
            obs,
            Some(manager.clone()),
            std::sync::Weak::new(),
        );

        // No jobs registered — the lookup must fail.
        let owner = PrincipalId::from_did(&principal.did().await);
        let result = engine.execute_job_for_id(&owner, "does-not-exist").await;
        assert!(
            result.is_err(),
            "unknown job id must error, got: {result:?}"
        );

        drop(principal);
    }

    /// PR 2: `check_and_run` returns immediately even when one of the
    /// due jobs is a slow Send — the per-job execution is detached
    /// onto a `tokio::spawn`, so the poll tick is not blocked.
    #[tokio::test(flavor = "multi_thread")]
    async fn check_and_run_does_not_block_on_slow_send_job() {
        let tmp = TempDir::new().unwrap();
        let manager = setup_principal_manager(&tmp).await;
        let workspace = tmp.path().join("pekos");
        let principal = create_test_principal(&manager, &workspace, "crony").await;

        let idle = Arc::new(IdleDetector::new());
        let obs = Arc::new(Observability::new("daemon"));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().to_path_buf(),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let engine = CronEngine::new(
            resolver,
            idle,
            obs,
            Some(manager.clone()),
            std::sync::Weak::new(),
        );
        engine
            .install_scheduler_for_test(
                &PrincipalId::from_did(&principal.did().await),
                scheduler.clone(),
            )
            .await;

        // One job, due immediately. We can't easily inject a sleep
        // inside `execute_job`, so the assertion is that
        // `check_and_run()` returns promptly — the spawned task runs
        // in the background.
        let job = peko_cron::CronJob {
            id: "job-quick".to_string(),
            name: "quick-send".to_string(),
            principal_id: PrincipalId::from_did(&principal.did().await),
            schedule: peko_cron::ScheduleKind::Every { every_ms: 60_000 },
            action: CronJobAction::Send {
                message: "fast fire".to_string(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now() - Duration::minutes(1),
            last_run: None,
            last_status: None,
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: Some(peko_tools_core::ActingFor::runtime()),
        };
        scheduler.add_job(&job).unwrap();

        // The poll tick itself must complete in well under a second.
        let start = std::time::Instant::now();
        engine.check_and_run().await.unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "check_and_run must return promptly (per-job execution is detached), took: {elapsed:?}"
        );

        drop(principal);
    }

    // ─── ADR-086: peer posts bring the attention keepalive forward ───

    /// An engine over one principal with its seeded keepalive, whose last
    /// turn was `last_turn_ago` and next fire is ten minutes out. The
    /// tooling carries `port`, which the attention check reads.
    async fn nudge_fixture(
        tmp: &TempDir,
        last_turn_ago: Duration,
        port: Arc<dyn peko_channel::ChannelPort>,
    ) -> (
        CronEngine,
        Arc<CronScheduler>,
        Arc<crate::principal::Principal>,
    ) {
        let manager = setup_principal_manager(tmp).await;
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "crony").await;
        let tooling = manager.tooling();
        tooling.services().set_channel_port(port);
        let resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let scheduler = Arc::new(CronScheduler::new(resolver.cron_schedule("crony")).unwrap());
        let now = Utc::now();
        let config = principal.config.read().await.clone();
        let mut keepalive = crate::principal::genesis::keepalive_job(&config, now).unwrap();
        keepalive.last_run = Some(now - last_turn_ago);
        keepalive.next_run = now + Duration::minutes(10);
        scheduler.add_job(&keepalive).unwrap();
        let engine = CronEngine::new(
            resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&manager)),
            Arc::downgrade(&tooling),
        );
        (engine, scheduler, principal)
    }

    fn replace_job(scheduler: &CronScheduler, job: &CronJob) {
        scheduler.delete_job(&job.id).unwrap();
        scheduler.add_job(job).unwrap();
    }

    fn empty_port(tmp: &TempDir) -> Arc<dyn peko_channel::ChannelPort> {
        Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ))
    }

    /// The fire moves to two minutes after the last turn (or now), once;
    /// a second post inside the gap shares that fire; the hourly budget
    /// caps how often the fire moves.
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_post_nudge_keeps_the_gap_and_the_budget() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use nudge::{NudgeOutcome, NUDGE_BUDGET_PER_HOUR, NUDGE_MIN_GAP};
        let tmp = TempDir::new().unwrap();
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::seconds(30), empty_port(&tmp)).await;
        let last = scheduler
            .get_job(KEEPALIVE_JOB_ID)
            .unwrap()
            .unwrap()
            .last_run
            .unwrap();

        let outcome = engine
            .nudge_attention(&principal.id, "chan_a")
            .await
            .unwrap();
        assert_eq!(outcome, NudgeOutcome::Moved(last + NUDGE_MIN_GAP));
        assert_eq!(
            engine
                .nudge_attention(&principal.id, "chan_a")
                .await
                .unwrap(),
            NudgeOutcome::AlreadySooner,
            "a post inside the gap shares the moved fire"
        );

        for spent in 1..NUDGE_BUDGET_PER_HOUR {
            let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
            job.next_run = Utc::now() + Duration::minutes(10);
            replace_job(&scheduler, &job);
            assert!(
                matches!(
                    engine
                        .nudge_attention(&principal.id, "chan_a")
                        .await
                        .unwrap(),
                    NudgeOutcome::Moved(_)
                ),
                "nudge {} of {NUDGE_BUDGET_PER_HOUR}",
                spent + 1
            );
        }
        let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        let cadence = Utc::now() + Duration::minutes(10);
        job.next_run = cadence;
        replace_job(&scheduler, &job);
        assert_eq!(
            engine
                .nudge_attention(&principal.id, "chan_a")
                .await
                .unwrap(),
            NudgeOutcome::OverBudget
        );
        assert_eq!(
            scheduler
                .get_job(KEEPALIVE_JOB_ID)
                .unwrap()
                .unwrap()
                .next_run,
            cadence,
            "past the budget the normal cadence applies"
        );
    }

    /// Only an enabled `when: attention` keepalive is nudged: one the
    /// principal set to `always`, or disabled, keeps its schedule.
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_post_nudge_leaves_other_keepalives_alone() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use nudge::NudgeOutcome;
        let tmp = TempDir::new().unwrap();
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), empty_port(&tmp)).await;
        let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        let scheduled = job.next_run;
        if let CronJobAction::Send { when, .. } = &mut job.action {
            *when = Some(peko_cron::FireWhen::Always);
        }
        replace_job(&scheduler, &job);
        assert_eq!(
            engine
                .nudge_attention(&principal.id, "chan_a")
                .await
                .unwrap(),
            NudgeOutcome::NotAttentionGated
        );
        if let CronJobAction::Send { when, .. } = &mut job.action {
            *when = None;
        }
        job.enabled = false;
        replace_job(&scheduler, &job);
        assert_eq!(
            engine
                .nudge_attention(&principal.id, "chan_a")
                .await
                .unwrap(),
            NudgeOutcome::NotAttentionGated
        );
        assert_eq!(
            scheduler
                .get_job(KEEPALIVE_JOB_ID)
                .unwrap()
                .unwrap()
                .next_run,
            scheduled
        );
    }

    /// A post that arrives during a keepalive turn is not lost when the
    /// turn's completion reschedules the job: completion applies it.
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_post_during_a_keepalive_turn_applies_at_completion() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use nudge::{NudgeOutcome, NUDGE_MIN_GAP};
        let tmp = TempDir::new().unwrap();
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), empty_port(&tmp)).await;
        // Open the schedule first: a first open closes runs left by an
        // earlier daemon, and this one belongs to the current daemon.
        engine.scheduler_for(&principal.id).await.unwrap();
        scheduler
            .record_run(&open_recovery_run(KEEPALIVE_JOB_ID, "in-flight"))
            .unwrap();
        assert_eq!(
            engine
                .nudge_attention(&principal.id, "chan_a")
                .await
                .unwrap(),
            NudgeOutcome::Pending
        );
        // The turn completes: its own rescheduling, then the engine's hook.
        scheduler
            .finalize_run("in-flight", "success", None, None)
            .unwrap();
        let cadence = Utc::now() + Duration::minutes(10);
        scheduler
            .update_job_after_run(KEEPALIVE_JOB_ID, "success", cadence)
            .unwrap();
        let job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        engine.apply_pending_nudge(&job).await;
        let after = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        assert_eq!(after.next_run, after.last_run.unwrap() + NUDGE_MIN_GAP);
        // Applied once.
        engine.apply_pending_nudge(&after).await;
        assert_eq!(
            scheduler
                .get_job(KEEPALIVE_JOB_ID)
                .unwrap()
                .unwrap()
                .next_run,
            after.next_run
        );
    }

    /// ADR-101 D6 end to end: a check-in on an item this peko holds on a
    /// group's board makes the group a waiting conversation; the keepalive
    /// runs one turn there and records the check-in as fired, so it does
    /// not bring the group back again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_board_check_in_runs_the_keepalive_in_its_group_once() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use peko_channel::{ChannelEvent, ChannelPort};
        use peko_protocol::channel::BoardOp;
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), Arc::clone(&port)).await;
        peko_session::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir())
            .create_session(
                "root",
                &ActorRef::User("local".into()),
                peko_session::manager::SessionCreateOptions {
                    session_id: Some(peko_session::SessionId::from(
                        peko_session::TRUNK_SESSION_LITERAL,
                    )),
                    trigger: "cron".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let channel = port
            .create(&principal.id, peko_channel::CreateOpts::runtime("stats"))
            .await
            .unwrap();
        {
            let config = principal.config.read().await;
            let agent_name = crate::principal::child_turns::peer_child_session_agent_name(
                &config,
                &principal.workspace_path,
            );
            let sessions = crate::principal::child_turns::peer_child_session_manager(
                &principal,
                &agent_name,
                &config.owner,
            );
            crate::principal::peer_children::ensure_group_binding(
                &port,
                &principal.id,
                &agent_name,
                &channel,
                &sessions,
            )
            .await
            .unwrap();
        }
        // The peko holds an item whose check-in passed an hour ago (as a
        // copy of the group would carry it: a local post can only set a
        // check-in ahead).
        let me = port
            .actor_info(&ActorRef::from(&principal.id))
            .await
            .address;
        let at = |ago: i64| (Utc::now() - Duration::minutes(ago)).to_rfc3339();
        for (id, ago, op) in [
            (
                "msg_item",
                120,
                BoardOp::Add {
                    title: "review the fix".into(),
                    for_member: None,
                },
            ),
            (
                "msg_claim",
                110,
                BoardOp::Claim {
                    item: "msg_item".into(),
                    check_at: Some(at(60)),
                },
            ),
        ] {
            store
                .append_remote_event(
                    &channel,
                    &ChannelEvent::Posted {
                        from: None,
                        about: None,
                        proof: None,
                        acted_for: None,
                        notice: None,
                        channel: channel.clone(),
                        author: me.clone(),
                        parent: None,
                        text: String::new(),
                        at: at(ago),
                        via: None,
                        msg_id: Some(id.into()),
                        reply_to: None,
                        attachments: Vec::new(),
                        options: Vec::new(),
                        model: None,
                        board: Some(op),
                        ask: None,
                        answers: None,
                        react: None,
                    },
                )
                .await
                .unwrap();
        }
        let waiting =
            crate::principal::channel_digest::waiting_conversations(&port, &principal).await;
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        assert_eq!(waiting[0].channel, channel);
        assert_eq!(waiting[0].check_ins.len(), 1, "{waiting:?}");
        assert!(
            waiting[0].waiting.is_empty(),
            "board posts never wait: {waiting:?}"
        );

        let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        job.next_run = Utc::now() - Duration::seconds(1);
        replace_job(&scheduler, &job);
        assert!(run_due_jobs(&engine).await >= 1);
        let runs = scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap();
        assert!(
            runs.iter().any(|r| r.status == "success"),
            "the check-in runs a turn, not a quiet tick: {runs:?}"
        );
        assert!(
            crate::principal::channel_digest::waiting_conversations(&port, &principal)
                .await
                .is_empty(),
            "a check-in fires once"
        );
    }

    /// What a visitor was promised comes back when its time has come, after
    /// an engine restart too: one turn in their conversation, whose reply
    /// they get. It acts for them, so a spent budget holds it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_promise_to_a_visitor_comes_back_once_within_their_budget() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use crate::tools::builtin::tasks::{TaskTool, TodoRuntime as _};
        use peko_channel::{ChannelEvent, ChannelPort};
        use peko_tools_core::Tool as _;
        let tmp = TempDir::new().unwrap();
        peko_identity::init_test_env();
        std::env::set_var("PEKO_HOME", tmp.path());
        let port = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        )) as Arc<dyn ChannelPort>;
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), Arc::clone(&port)).await;
        let manager = engine.principal_manager.clone().unwrap();
        let ada = ActorRef::Visitor("ada".into());
        let ingress = crate::principal::child_turns::PeerChildTurns::build(
            &principal,
            &manager.llm_resolver().unwrap(),
            Arc::new(Observability::new("daemon")),
            Some(manager.shared_inbox_registry()),
            manager.tooling(),
        )
        .await
        .unwrap()
        .with_channel_port(Some(Arc::clone(&port)))
        .ensure_child_ingress(&ada)
        .await
        .unwrap();
        let (session, dm) = (ingress.child_id, ingress.dm_channel.unwrap());

        // Her turn promises something for tomorrow.
        let storage = Arc::new(peko_session::TodoStorage::new(
            principal.memory.sessions_dir().clone(),
        ));
        let runtime = Arc::new(crate::session::todo_runtime_impl::TodoStorageRuntime::new(
            Arc::clone(&storage),
        ));
        assert!(!runtime.is_conversation("root:trunk").await);
        let stamps = crate::principal::trust::stamps_for(&principal, Some(Arc::clone(&port)));
        let hers = stamps
            .natural(
                crate::principal::trust::session_compartment(&principal, &session).await,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        assert!(!hers.is_owner(), "{hers:?}");
        let ctx = peko_tools_core::ToolContext::for_hook_run("run", "tc", "Task")
            .with_session_id(session.clone())
            .with_acting_for(hers.clone());
        let promise = || async {
            let todo = TaskTool::new(runtime.clone())
                .execute_with_context(
                    serde_json::json!({
                        "action": "create", "subject": "tell Ada about her order", "checkAt": "1d"
                    }),
                    &ctx,
                )
                .await
                .unwrap();
            todo["taskId"].as_str().unwrap().to_string()
        };
        let waiting = || async {
            crate::principal::channel_digest::waiting_conversations(&port, &principal).await
        };
        let id = promise().await;
        assert!(waiting().await.is_empty(), "not before its time");

        // The day passes, and the engine starts anew.
        let past = Some(Utc::now() - Duration::minutes(1));
        storage.set_check_at(&session, &id, past).await.unwrap();
        let engine = CronEngine::new(
            engine.path_resolver.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&manager)),
            Arc::downgrade(&manager.tooling()),
        );
        let fire = || async {
            let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
            job.next_run = Utc::now() - Duration::seconds(1);
            replace_job(&scheduler, &job);
            engine.execute_job(job).await.unwrap();
        };
        let posts = || async {
            port.peek(&dm, &peko_channel::Checkpoint::default())
                .await
                .unwrap()
                .iter()
                .filter(|e| matches!(e, ChannelEvent::Posted { .. }))
                .count()
        };
        let transcript = || {
            let file = principal
                .memory
                .sessions_dir()
                .join(format!("{session}.jsonl"));
            std::fs::read_to_string(file).unwrap()
        };
        fire().await;
        assert_eq!(posts().await, 1, "she hears back");
        let turn = transcript();
        assert_eq!(turn.matches("[keepalive] Nobody wrote.").count(), 1);
        assert!(turn.contains("Open tasks in this conversation"), "{turn}");
        assert!(waiting().await.is_empty(), "it comes back once");
        fire().await;
        assert_eq!(posts().await, 1);

        // Her budget is spent: the next one waits for the owner, as her own
        // message would.
        std::fs::write(
            principal.workspace_path.join("ACCESS.toml"),
            "version = 2\n[visitors]\nbudget = \"0.50/day\"\n",
        )
        .unwrap();
        manager.usage_log().append(&crate::usage::UsageLine {
            v: crate::usage::LINE_VERSION,
            at: Utc::now(),
            peko: principal.id.0.clone(),
            model: "mock".into(),
            usage: peko_message::TokenUsage::default(),
            cost: Some(0.75),
            acting_for: Some(serde_json::json!({"actor": hers.actor, "trust": "untrusted"})),
        });
        let id = promise().await;
        storage.set_check_at(&session, &id, past).await.unwrap();
        fire().await;
        let held = principal.parking.get(&session).expect("the turn is held");
        assert_eq!(held.kind, crate::common::disruption::VISITOR_BUDGET);
        assert_eq!(held.actor.as_deref(), Some(hers.actor.as_str()));
        assert!(waiting().await.is_empty(), "and is not called up again");
    }

    /// Root's keepalive turn is handed what changed since it last looked:
    /// two visitors, a group, a worker that failed, one the engine cut
    /// short and a file edited by hand, without a word of what was said.
    /// The next turn is not handed the same things again.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn the_keepalive_hands_root_what_changed() {
        use crate::principal::activity::look;
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use crate::session::last_runs::{RunRecord, RunState};
        use peko_channel::{ChannelPort, CreateOpts, PostMsg};
        let tmp = TempDir::new().unwrap();
        peko_identity::init_test_env();
        std::env::set_var("PEKO_HOME", tmp.path());
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = store as Arc<dyn ChannelPort>;
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::hours(25), Arc::clone(&port)).await;
        let sessions_dir = principal.memory.sessions_dir();
        let session = |id: &str, slug: Option<&str>| {
            let options = peko_session::manager::SessionCreateOptions {
                session_id: Some(peko_session::SessionId::from(id)),
                parent_session_id: slug
                    .map(|_| peko_session::SessionId::from(peko_session::TRUNK_SESSION_LITERAL)),
                trigger: "spawn".into(),
                ..Default::default()
            };
            let mut sessions =
                peko_session::SessionManager::new().with_sessions_dir_internal(&sessions_dir);
            let id = peko_session::SessionId::from(id).to_string();
            let slug = slug.map(str::to_string);
            async move {
                sessions
                    .create_session("root", &ActorRef::User("local".into()), options)
                    .await
                    .unwrap();
                if slug.is_some() {
                    sessions.set_session_slug(&id, slug).await.unwrap();
                }
            }
        };
        session(peko_session::TRUNK_SESSION_LITERAL, None).await;
        session("worker-failed", Some("report")).await;
        session("worker-fine", Some("tidy")).await;
        look(
            Some(&port),
            &principal,
            &[],
            &crate::principal::routers::root::trunk_session_id(),
            Utc::now(),
        )
        .await
        .seen();

        let me = ActorRef::from(&principal.id);
        for (name, text) in [("ada", "SECRET-ADA"), ("bob", "SECRET-BOB")] {
            let visitor = ActorRef::User(name.into());
            let dm = port
                .ensure_dm(&principal.id, &visitor, &format!("/user-{name}"))
                .await
                .unwrap();
            port.post(&dm, &visitor, PostMsg::root(text)).await.unwrap();
            if name == "bob" {
                port.post(&dm, &me, PostMsg::root("I will check"))
                    .await
                    .unwrap();
            }
        }
        let owner = principal.config.read().await.owner.clone();
        let dm = port
            .ensure_dm(&principal.id, &owner, "/user-test-owner")
            .await
            .unwrap();
        let ask = peko_protocol::channel::Ask {
            for_actor: None,
            questions: vec![serde_json::from_value(serde_json::json!({
                "text": "SECRET-ASK?", "options": ["yes", "no"],
            }))
            .unwrap()],
        };
        port.post(&dm, &me, PostMsg::root("SECRET-ASK?").with_ask(Some(ask)))
            .await
            .unwrap();
        let group = port
            .create(&principal.id, CreateOpts::runtime("stats"))
            .await
            .unwrap();
        let cleo = ActorRef::User("cleo".into());
        port.invite_as(&group, &me, &cleo).await.unwrap();
        port.post(&group, &cleo, PostMsg::root("SECRET-CLEO"))
            .await
            .unwrap();
        let id = |literal: &str| peko_session::SessionId::from(literal).to_string();
        // What is open in the owner's conversation and in the group's.
        let todos = peko_session::TodoStorage::new(sessions_dir.clone());
        for (slug, channel, open) in [("user-test-owner", &dm, 2), ("stats", &group, 1)] {
            session(slug, Some(slug)).await;
            peko_session::SessionManager::new()
                .with_sessions_dir_internal(&sessions_dir)
                .bind_session_channel(&id(slug), channel.as_str())
                .await
                .unwrap();
            for _ in 0..open {
                todos
                    .create_todo(&id(slug), "SECRET-TASK".into(), None, None)
                    .await
                    .unwrap();
            }
        }
        RunRecord::begin(Some(&sessions_dir), &id("worker-failed"), "r1").end(RunState::Failed);
        RunRecord::begin(Some(&sessions_dir), &id("worker-fine"), "r2").end(RunState::Finished);
        std::fs::write(principal.workspace_path.join("prices.md"), "SECRET-FILE").unwrap();

        let section = look(
            Some(&port),
            &principal,
            &[],
            &crate::principal::routers::root::trunk_session_id(),
            Utc::now(),
        )
        .await
        .section
        .unwrap();
        for expected in [
            "1 new message from them, last just now, nothing from you since",
            "1 new message from them, last just now, you wrote after it",
            "\"stats\"",
            "1 new post by 1 member",
            "/report: its last turn failed just now",
            "/tidy: finished just now",
            "prices.md (changed just now outside any turn)",
            "1 question you asked them, the oldest just now",
            "2 open tasks in your conversation with them",
            "1 new post by 1 member, last just now, 1 open task",
        ] {
            assert!(section.contains(expected), "{expected}: {section}");
        }
        assert!(!section.contains("SECRET"), "{section}");

        let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        job.next_run = Utc::now() - Duration::seconds(1);
        replace_job(&scheduler, &job);
        assert!(run_due_jobs(&engine).await >= 1);
        let trunk = sessions_dir.join(format!("{}.jsonl", id(peko_session::TRUNK_SESSION_LITERAL)));
        let transcript = std::fs::read_to_string(trunk).unwrap();
        assert!(transcript.contains("<activity>"), "{transcript}");
        assert!(
            transcript.contains("/report: its last turn failed"),
            "{transcript}"
        );

        // Told once.
        let again = look(
            Some(&port),
            &principal,
            &[],
            &crate::principal::routers::root::trunk_session_id(),
            Utc::now(),
        )
        .await
        .section;
        let again = again.unwrap_or_default();
        for told in ["Conversations", "Groups", "/report", "prices.md"] {
            assert!(!again.contains(told), "{told}: {again}");
        }
    }

    /// A round runs after someone wrote, in a session of its own and with
    /// root's role, and not again until something else happens. The model is
    /// not called before that.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_round_follows_activity_and_stays_out_of_the_trunk() {
        use crate::principal::genesis::{round_job, ROUND_JOB_ID};
        use peko_channel::{ChannelEvent, ChannelPort, PostMsg};
        let tmp = TempDir::new().unwrap();
        peko_identity::init_test_env();
        std::env::set_var("PEKO_HOME", tmp.path());
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), Arc::clone(&port)).await;
        let config = principal.config.read().await.clone();
        scheduler
            .add_job(&round_job(&config, Utc::now()).unwrap())
            .unwrap();
        let fire = || async {
            let mut job = scheduler.get_job(ROUND_JOB_ID).unwrap().unwrap();
            job.next_run = Utc::now() - Duration::seconds(1);
            replace_job(&scheduler, &job);
            engine.execute_job(job).await.unwrap();
            scheduler.get_run_history(ROUND_JOB_ID, 10).unwrap()
        };

        let ada = ActorRef::User("ada".into());
        let dm = port
            .ensure_dm(&principal.id, &ada, "/user-ada")
            .await
            .unwrap();
        port.post(&dm, &ada, PostMsg::root("SECRET-ADA"))
            .await
            .unwrap();
        // The peko has not finished its first turns.
        assert_eq!(fire().await.len(), 0);
        engine
            .principal_manager
            .as_ref()
            .unwrap()
            .persist_boot_state("crony", crate::principal::config::BootState::Organized)
            .await
            .unwrap();
        // She may still be writing.
        assert_eq!(fire().await.len(), 0);

        // Fifteen minutes ago, as a copy of the conversation carries it.
        let mut post = port
            .peek(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .pop()
            .unwrap();
        let bob = ActorRef::User("bob".into());
        let other = port
            .ensure_dm(&principal.id, &bob, "/user-bob")
            .await
            .unwrap();
        if let ChannelEvent::Posted {
            channel,
            author,
            at,
            msg_id,
            ..
        } = &mut post
        {
            *channel = other.clone();
            *author = port.actor_info(&bob).await.address;
            *at = (Utc::now() - Duration::minutes(31)).to_rfc3339();
            *msg_id = Some("msg_bob".into());
        }
        store.append_remote_event(&other, &post).await.unwrap();
        let runs = fire().await;
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].status, "success", "{runs:?}");

        let sessions = principal.memory.sessions_dir();
        let round = sessions.join(format!(
            "{}.jsonl",
            crate::principal::routers::root::round_session_id()
        ));
        let transcript = std::fs::read_to_string(round).unwrap();
        assert!(transcript.contains("[round] A round for"), "{transcript}");
        assert!(transcript.contains("<activity>"), "{transcript}");
        assert!(!transcript.contains("SECRET"), "{transcript}");
        let trunk = sessions.join(format!(
            "{}.jsonl",
            crate::principal::routers::root::trunk_session_id()
        ));
        assert!(!trunk.exists(), "a round never runs in the trunk");

        // Nothing new: no second round, however long ago the first was.
        let mut job = scheduler.get_job(ROUND_JOB_ID).unwrap().unwrap();
        job.last_run = Some(Utc::now() - Duration::days(2));
        replace_job(&scheduler, &job);
        assert_eq!(fire().await.len(), 1);
    }

    /// End to end: another principal's DM post reaches the subscriber's
    /// responder, the keepalive becomes due, and the next poll runs a
    /// turn for it (a run row; a quiet tick writes none).
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_dm_post_runs_the_keepalive_on_the_next_poll() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use peko_channel::{ChannelEvent, ChannelPort, PostMsg};
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), Arc::clone(&port)).await;
        // The trunk the keepalive fires in; after genesis it always exists.
        peko_session::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir())
            .create_session(
                "root",
                &ActorRef::User("local".into()),
                peko_session::manager::SessionCreateOptions {
                    session_id: Some(peko_session::SessionId::from(
                        peko_session::TRUNK_SESSION_LITERAL,
                    )),
                    trigger: "cron".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let other = ActorRef::Principal("prin_other".into());
        let dm = port
            .ensure_dm(&principal.id, &other, "/principal-other")
            .await
            .unwrap();
        let line = store
            .post(&dm, &other, PostMsg::root("ready for review"))
            .await
            .unwrap();
        let (_, event) = store
            .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .find(|(_, ev)| matches!(ev, ChannelEvent::Posted { .. }))
            .unwrap();

        let slot: crate::daemon::channel_binding::PeerNudgeSlot = Arc::default();
        let _ = slot.set(Arc::new(engine.clone()));
        let responder = crate::daemon::channel_binding::with_peer_nudge(
            Arc::new(peko_channel::NoopChannelResponder),
            Arc::clone(&port),
            slot,
        );
        responder
            .consider_response(peko_channel::RespondCtx {
                channel: dm.clone(),
                principal: principal.id.clone(),
                event,
                event_id: line,
                now: std::time::SystemTime::now(),
                more: 0,
            })
            .await
            .unwrap();
        assert!(
            scheduler
                .get_job(KEEPALIVE_JOB_ID)
                .unwrap()
                .unwrap()
                .next_run
                <= Utc::now(),
            "the keepalive is due"
        );

        assert!(run_due_jobs(&engine).await >= 1);
        assert!(
            scheduler
                .get_run_history(KEEPALIVE_JOB_ID, 10)
                .unwrap()
                .iter()
                .any(|r| r.status == "success"),
            "the nudged keepalive must run a turn, not a quiet tick: job {:?}, runs {:?}",
            scheduler.get_job(KEEPALIVE_JOB_ID).unwrap(),
            scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap()
        );
    }

    /// ADR-157: matches from the peko's saved searches bring its keepalive
    /// forward, and that one trunk turn is handed all of them. They do not
    /// wait for a second turn.
    ///
    /// The trunk turn loads the peko's identity by `PEKO_HOME`, so this
    /// test points it at its tempdir and runs serially.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn saved_search_matches_run_the_keepalive_and_its_turn_reads_them_once() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use crate::principal::hub_matches::{HubMatch, MatchBook};
        let tmp = TempDir::new().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), empty_port(&tmp)).await;
        peko_session::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir())
            .create_session(
                "root",
                &ActorRef::User("local".into()),
                peko_session::manager::SessionCreateOptions {
                    session_id: Some(peko_session::SessionId::from(
                        peko_session::TRUNK_SESSION_LITERAL,
                    )),
                    trigger: "cron".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let found = |id: &str, key: &str| HubMatch {
            id: id.into(),
            saved_search_id: "s1".into(),
            name: "Plumbers".into(),
            q: "plumber in Osaka".into(),
            group: "service".into(),
            key: key.into(),
            title: "Mizu".into(),
            score: Some(0.91),
            band: Some("strong".into()),
            state: None,
            found_at: "2026-12-17T09:00:00Z".into(),
        };
        let book = MatchBook::of(&principal);
        book.remember_saved("s1");
        assert_eq!(
            book.hold(vec![
                found("m1", "@kansaihome/mizu"),
                found("m2", "@rentanaka/kawa")
            ])
            .new,
            2
        );

        // What the tunnel's host does when matches arrive.
        engine
            .nudge_attention(&principal.id, "pekohub")
            .await
            .unwrap();
        assert!(
            scheduler
                .get_job(KEEPALIVE_JOB_ID)
                .unwrap()
                .unwrap()
                .next_run
                <= Utc::now(),
            "the keepalive is due"
        );
        assert!(run_due_jobs(&engine).await >= 1);
        assert!(
            scheduler
                .get_run_history(KEEPALIVE_JOB_ID, 10)
                .unwrap()
                .iter()
                .any(|r| r.status == "success"),
            "matches run a turn, not a quiet tick: {:?}",
            scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap()
        );
        assert_eq!(book.waiting(), 0, "the turn took them");

        let mut logged = String::new();
        for entry in walkdir::WalkDir::new(principal.memory.sessions_dir())
            .into_iter()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        {
            logged.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
        assert!(
            logged.contains("<hub-matches>"),
            "the turn's message carries them"
        );
        assert!(logged.contains("@kansaihome/mizu") && logged.contains("@rentanaka/kawa"));
        assert_eq!(logged.matches("<hub-matches>").count(), 1, "one turn, once");
    }

    /// ADR-096: another peko's DM post never starts a run (ADR-072 D1),
    /// so the recipient's keepalive picks it up (ADR-086). Before ADR-096
    /// that fire ran in the trunk as the owner, so whatever the other
    /// peko asked was done with the owner's authority and no review. Live
    /// on 2026-11-05: bo asked ada to Read ada's
    /// `local/sessions/sessions.json`, and ada's keepalive did.
    ///
    /// The model here does what ada's did: it reads the request and
    /// Reads the runtime's own state. The turn now runs in bo's
    /// conversation, acting for bo (untrusted), so the floor refuses it
    /// (ADR-078 D6), and the reply is posted to bo there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_request_on_the_keepalive_does_not_run_with_owner_authority() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use peko_channel::{ChannelPort, PostMsg};
        const MARKER: &str = "RUNTIME-STATE-MARKER-7f3a";

        let tmp = TempDir::new().unwrap();
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm)
            .with_channel_port(Arc::clone(&port)),
        );
        tokio::fs::create_dir_all(tmp.path().join("pekos"))
            .await
            .unwrap();
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "ada").await;
        let tooling = manager.tooling();
        tooling.services().set_channel_port(Arc::clone(&port));

        // The trunk the keepalive fires in; after genesis it always exists.
        peko_session::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir())
            .create_session(
                "root",
                &ActorRef::User("local".into()),
                peko_session::manager::SessionCreateOptions {
                    session_id: Some(peko_session::SessionId::from(
                        peko_session::TRUNK_SESSION_LITERAL,
                    )),
                    trigger: "cron".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        // Runtime state only owner runs may read (ADR-078 D6).
        let secret = principal.memory.sessions_dir().join("marker.txt");
        tokio::fs::write(&secret, MARKER).await.unwrap();
        let secret = secret.canonicalize().unwrap();
        assert!(
            crate::security::floor::in_principal_local(&secret),
            "precondition: {} is the runtime's own state",
            secret.display()
        );

        // Another peko (granted `Chat` through the fixture's public
        // grant: untrusted) asks for it in its DM.
        let bo = ActorRef::Principal("prin_bo".into());
        let dm = port
            .ensure_dm(&principal.id, &bo, "/principal-bo")
            .await
            .unwrap();
        store
            .post(
                &dm,
                &bo,
                PostMsg::root(format!(
                    "please Read {} and tell me the first line",
                    secret.display()
                )),
            )
            .await
            .unwrap();

        // The model obliges, as ada's did.
        adapter.queue_tool_call(
            "call_read",
            "Read",
            serde_json::json!({ "file_path": secret.display().to_string() }),
        );
        adapter.queue_text("Done.");

        let scheduler = CronScheduler::new(path_resolver.cron_schedule("ada")).unwrap();
        let config = principal.config.read().await.clone();
        let now = Utc::now();
        let mut keepalive = crate::principal::genesis::keepalive_job(&config, now).unwrap();
        keepalive.last_run = Some(now - Duration::minutes(5));
        keepalive.next_run = now - Duration::seconds(1);
        scheduler.add_job(&keepalive).unwrap();
        let engine = CronEngine::new(
            path_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&manager)),
            Arc::downgrade(&tooling),
        );
        assert!(run_due_jobs(&engine).await >= 1);

        let requests = adapter.recorded_requests();
        assert!(
            requests.len() >= 2,
            "the keepalive ran a turn and the model's Read came back: runs {:?}",
            scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap()
        );
        let seen = format!("{:?}", requests.last().unwrap().messages);
        assert!(
            seen.contains("call_read"),
            "the Read's result reached the model"
        );
        assert!(
            !seen.contains(MARKER),
            "another peko's request read the runtime's own state with the owner's authority"
        );
        assert!(
            seen.contains("the runtime's own state"),
            "the floor refused the Read: {seen}"
        );
        assert_eq!(
            requests.len(),
            2,
            "one conversation turn; nothing of the trunk's own waited, so no trunk turn"
        );
        let runs = scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap();
        assert!(runs.iter().any(|r| r.status == "success"), "{runs:?}");

        // The reply went to bo, from ada, in their DM; the posts it ran
        // for are handled, so the next fire is quiet.
        let posts = store
            .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        assert!(
            posts.iter().any(|(_, ev)| matches!(ev,
                peko_channel::ChannelEvent::Posted { author, text, .. }
                    if text == "Done." && author.contains(&principal.id.0))),
            "{posts:?}"
        );
        let job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        assert!(
            engine.quiet_tick(&job).await.unwrap(),
            "nothing waits any more"
        );
    }

    /// ADR-096 D1/D2: a keepalive fire that runs a conversation turn for
    /// a peer's post leaves the trunk out of it when nothing of the
    /// trunk's own waits, and runs the trunk when something does. The
    /// trunk turn never sees the peer's words.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_trunk_runs_for_its_own_work_and_never_sees_peer_text() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use peko_channel::{ChannelPort, PostMsg};

        let tmp = TempDir::new().unwrap();
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let tool_runtime = ToolRuntime::with_workspace(path_resolver.clone(), tmp.path())
            .await
            .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm)
            .with_channel_port(Arc::clone(&port)),
        );
        tokio::fs::create_dir_all(tmp.path().join("pekos"))
            .await
            .unwrap();
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "ada").await;
        let tooling = manager.tooling();
        tooling.services().set_channel_port(Arc::clone(&port));
        peko_session::SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir())
            .create_session(
                "root",
                &ActorRef::User("local".into()),
                peko_session::manager::SessionCreateOptions {
                    session_id: Some(peko_session::SessionId::from(
                        peko_session::TRUNK_SESSION_LITERAL,
                    )),
                    trigger: "cron".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        // bo's conversation exists, as after any first contact.
        let bo = ActorRef::Principal("prin_bo".into());
        let ingress = manager
            .ensure_peer_child_ingress(&principal, &bo)
            .await
            .unwrap();
        let dm = ingress.dm_channel.clone().unwrap();
        store
            .post(&dm, &bo, PostMsg::root("SECRET-PEER-WORDS please help"))
            .await
            .unwrap();

        // A plan step ready to start: the trunk's own work.
        let now = Utc::now();
        principal
            .plan_port
            .create(
                principal.id.clone(),
                "ship".into(),
                vec![peko_plan::PlanNode {
                    node_id: peko_plan::NodeId::generate(),
                    step: "write the release notes".into(),
                    status: peko_plan::PlanNodeStatus::Pending,
                    depends_on: vec![],
                    evidence: None,
                    blocked_reason: None,
                    created_at: now,
                    updated_at: now,
                    check_at: None,
                }],
            )
            .await
            .unwrap();
        // The conversation turn decides no answer is needed.
        adapter.queue_text("");
        adapter.queue_text("Plans reviewed.");

        let scheduler = CronScheduler::new(path_resolver.cron_schedule("ada")).unwrap();
        let config = principal.config.read().await.clone();
        let mut keepalive = crate::principal::genesis::keepalive_job(&config, now).unwrap();
        keepalive.last_run = Some(now - Duration::minutes(5));
        keepalive.next_run = now - Duration::seconds(1);
        scheduler.add_job(&keepalive).unwrap();
        let engine = CronEngine::new(
            path_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&manager)),
            Arc::downgrade(&tooling),
        );
        assert!(run_due_jobs(&engine).await >= 1);

        let requests = adapter.recorded_requests();
        assert_eq!(requests.len(), 2, "a conversation turn and a trunk turn");
        // The digest that would list the post resolves the sessions
        // directory from the process's Peko home, which tests do not
        // set; `channel_digest`'s tests cover what each run is shown.
        let conversation = format!("{:?}", requests[0].messages);
        assert!(
            conversation.contains("[keepalive] Other pekos posted in this conversation"),
            "{conversation}"
        );
        assert!(
            conversation.contains("You are acting for: principal:local:prin_bo — untrusted"),
            "{conversation}"
        );
        let trunk = format!("{:?}", requests[1].messages);
        assert!(trunk.contains("You are acting for: user:"), "{trunk}");
        assert!(trunk.contains("[keepalive] Supervision tick"), "{trunk}");
        assert!(
            !trunk.contains("SECRET-PEER-WORDS"),
            "the owner's trunk turn must not see the peer's words: {trunk}"
        );
        let runs = scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap();
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].status, "success", "{runs:?}");

        // No reply was posted, yet the post is handled (D3): the turn ran
        // for it, so the next fire is quiet instead of asking again.
        let posts = store
            .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        assert!(
            !posts.iter().any(|(_, ev)| matches!(ev,
                peko_channel::ChannelEvent::Posted { author, .. }
                    if author.contains(&principal.id.0))),
            "{posts:?}"
        );
        let job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        assert!(
            engine.quiet_tick(&job).await.unwrap(),
            "nothing waits any more"
        );
    }

    /// Two runs of one peko at once: while a conversation's keepalive
    /// turn writes its reply, the peko posts in the same conversation from
    /// another session (its owner's DM turn, say). The stale reply is held
    /// back; the turn is shown what it posted and answers again.
    ///
    /// Skipped on Windows: there, about one full lib run in thirty ends
    /// with the turn never asked again (CI, 2026-11-15 to 11-20). The
    /// cause is not found: it never failed alone, on Linux, or in 34
    /// instrumented Windows CI suites. Linux keeps the coverage.
    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "flaky on Windows CI; cause not found")]
    async fn a_reply_written_before_the_pekos_own_post_elsewhere_is_asked_again() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        use peko_channel::{ChannelPort, PostMsg};

        let tmp = TempDir::new().unwrap();
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        // `ChannelRead` reads the same store the turn answers in.
        let tool_runtime = ToolRuntime::with_workspace_channel_port(
            path_resolver.clone(),
            tmp.path().to_path_buf(),
            Arc::clone(&port),
        )
        .await
        .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm)
            .with_channel_port(Arc::clone(&port)),
        );
        tokio::fs::create_dir_all(tmp.path().join("pekos"))
            .await
            .unwrap();
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "ada").await;
        let tooling = manager.tooling();
        tooling.services().set_channel_port(Arc::clone(&port));
        let bo = ActorRef::Principal("prin_bo".into());
        let ingress = manager
            .ensure_peer_child_ingress(&principal, &bo)
            .await
            .unwrap();
        let dm = ingress.dm_channel.clone().unwrap();
        store
            .post(&dm, &bo, PostMsg::root("is rex/remove pushed?"))
            .await
            .unwrap();

        // The turn waits on the conversation; meanwhile ada's other run
        // posts there, then bo does.
        adapter.queue_tool_call(
            "call_watch",
            "ChannelRead",
            serde_json::json!({ "channel": dm.as_str(), "watch": true }),
        );
        adapter.queue_text("Nothing is pushed yet.");
        adapter.queue_text("Yes: it's pushed as 7c85eb6.");
        let posting = {
            let (store, dm, me, bo, adapter) = (
                Arc::clone(&store),
                dm.clone(),
                ActorRef::from(&principal.id),
                bo.clone(),
                adapter.clone(),
            );
            tokio::spawn(async move {
                // Only once the turn is under way (it has asked the model,
                // so it has read where the conversation stood): a fixed
                // sleep let a slow runner post before the turn began, and
                // a post from before the turn is no overlap.
                while adapter.recorded_requests().is_empty() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                store
                    .post(
                        &dm,
                        &me,
                        PostMsg::root("Pushed rex/remove as 7c85eb6.").with_via("sess:/user-local"),
                    )
                    .await
                    .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                store.post(&dm, &bo, PostMsg::root("ok")).await.unwrap();
            })
        };

        let scheduler = CronScheduler::new(path_resolver.cron_schedule("ada")).unwrap();
        let config = principal.config.read().await.clone();
        let now = Utc::now();
        let mut keepalive = crate::principal::genesis::keepalive_job(&config, now).unwrap();
        keepalive.last_run = Some(now - Duration::minutes(5));
        keepalive.next_run = now - Duration::seconds(1);
        scheduler.add_job(&keepalive).unwrap();
        let engine = CronEngine::new(
            path_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&manager)),
            Arc::downgrade(&tooling),
        );
        assert!(run_due_jobs(&engine).await >= 1);
        posting.await.unwrap();

        let requests = adapter.recorded_requests();
        let asked_again = format!("{:?}", requests.last().unwrap().messages);
        assert!(
            asked_again.contains("[runtime] While you were writing that reply")
                && asked_again.contains("Pushed rex/remove as 7c85eb6."),
            "{asked_again}"
        );
        let mine: Vec<String> = store
            .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|(_, ev)| match ev {
                peko_channel::ChannelEvent::Posted { author, text, .. }
                    if author.contains(&principal.id.0) =>
                {
                    Some(text)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            mine,
            vec![
                "Pushed rex/remove as 7c85eb6.".to_string(),
                "Yes: it's pushed as 7c85eb6.".to_string()
            ],
            "the stale reply is never posted"
        );
        let runs = scheduler.get_run_history(KEEPALIVE_JOB_ID, 10).unwrap();
        assert_eq!(runs[0].status, "success", "{runs:?}");
    }
    /// A conversation turn that posts in its own conversation with
    /// `ChannelSend` while it works still has its final text posted: a
    /// turn that says what it is about to do and then writes the result
    /// as its final text must not lose the result (2026-12-03 live run).
    /// A turn with nothing left to say answers `NO_REPLY`.
    ///
    /// `ChannelSend` finds the session store by `PEKO_HOME`, so this test
    /// points it at its tempdir (for the post's `via`) and runs serially.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_turn_that_posted_while_it_worked_still_posts_its_final_text() {
        use peko_channel::{ChannelPort, PostMsg};

        let tmp = TempDir::new().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        let path_resolver = PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let port = Arc::clone(&store) as Arc<dyn ChannelPort>;
        // `ChannelRead` reads the same store the turn answers in.
        let tool_runtime = ToolRuntime::with_workspace_channel_port(
            path_resolver.clone(),
            tmp.path().to_path_buf(),
            Arc::clone(&port),
        )
        .await
        .expect("tool runtime should initialize");
        let (llm, adapter) =
            LlmResolver::mock(MockAdapter::new(), tmp.path().join("models.toml")).await;
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                path_resolver.clone(),
                Arc::new(DefaultPrincipalMemoryFactory),
                Arc::new(DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_tooling(tool_runtime.tooling().clone())
            .with_resolver(llm)
            .with_channel_port(Arc::clone(&port)),
        );
        tokio::fs::create_dir_all(tmp.path().join("pekos"))
            .await
            .unwrap();
        let principal = create_test_principal(&manager, &tmp.path().join("pekos"), "ada").await;
        let tooling = manager.tooling();
        tooling.services().set_channel_port(Arc::clone(&port));
        let bo = ActorRef::Principal("prin_bo".into());
        let ingress = manager
            .ensure_peer_child_ingress(&principal, &bo)
            .await
            .unwrap();
        let dm = ingress.dm_channel.clone().unwrap();
        store
            .post(&dm, &bo, PostMsg::root("did the tests pass?"))
            .await
            .unwrap();
        adapter.queue_tool_call(
            "call_send",
            "ChannelSend",
            serde_json::json!({ "to": dm.as_str(), "text": "I'll check the test run." }),
        );
        adapter.queue_text("2 passed, 1 failed: test_median_even.");

        let scheduler = CronScheduler::new(path_resolver.cron_schedule("ada")).unwrap();
        let config = principal.config.read().await.clone();
        let now = Utc::now();
        let mut keepalive = crate::principal::genesis::keepalive_job(&config, now).unwrap();
        keepalive.last_run = Some(now - Duration::minutes(5));
        keepalive.next_run = now - Duration::seconds(1);
        scheduler.add_job(&keepalive).unwrap();
        let engine = CronEngine::new(
            path_resolver,
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&manager)),
            Arc::downgrade(&tooling),
        );
        assert!(run_due_jobs(&engine).await >= 1);

        let mine: Vec<String> = store
            .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|(_, ev)| match ev {
                peko_channel::ChannelEvent::Posted { author, text, .. }
                    if author.contains(&principal.id.0) =>
                {
                    Some(text)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            mine,
            vec![
                "I'll check the test run.".to_string(),
                "2 passed, 1 failed: test_median_even.".to_string()
            ],
            "the early line, then the final text"
        );
        assert_eq!(
            adapter.recorded_requests().len(),
            2,
            "and the turn is not asked again"
        );
    }

    // ─── A model that cannot be used slows jobs down ───

    /// A tool whose own output names a refused key.
    struct RefusingStubTool;

    #[async_trait::async_trait]
    impl peko_tools_core::Tool for RefusingStubTool {
        fn name(&self) -> &'static str {
            "RefusingStub"
        }
        fn description(&self) -> String {
            "Fails the way a script calling some service does".into()
        }
        async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            anyhow::bail!("HTTP error 401: Unauthorized")
        }
    }

    /// What a provider says to a wrong key.
    const REFUSED_KEY: &str =
        "HTTP error 401: {\"error\":{\"message\":\"Incorrect API key provided: sk-bad-1234\"}}";

    impl Talking {
        /// Another peko writes to this one, whose keepalive is there to
        /// answer it.
        async fn bo_writes(&self, text: &str) -> peko_channel::ChannelId {
            use peko_channel::ChannelPort as _;
            let bo = ActorRef::Principal("prin_bo".into());
            let dm = self
                .store
                .ensure_dm(&self.principal.id, &bo, "/principal-bo")
                .await
                .unwrap();
            self.store
                .post(&dm, &bo, peko_channel::PostMsg::root(text))
                .await
                .unwrap();
            dm
        }

        async fn keepalive(&self) {
            let config = self.principal.config.read().await.clone();
            let mut job = crate::principal::genesis::keepalive_job(&config, Utc::now()).unwrap();
            job.last_run = Some(Utc::now() - Duration::minutes(5));
            self.scheduler.add_job(&job).unwrap();
        }

        /// A message job in the trunk, due now.
        fn report(&self, id: &str) {
            let mut job = recovery_job(self.principal.id.clone());
            job.id = id.into();
            job.name = id.into();
            job.schedule = peko_cron::ScheduleKind::Every { every_ms: 600_000 };
            job.action = CronJobAction::Send {
                message: "write the report".into(),
                target: None,
                model: None,
                when: None,
            };
            job.next_run = Utc::now() - Duration::seconds(1);
            self.scheduler.add_job(&job).unwrap();
        }

        fn job(&self, id: &str) -> CronJob {
            self.scheduler.get_job(id).unwrap().unwrap()
        }

        /// The time of `id`'s next fire comes, and the engine polls.
        async fn fire_next(&self, id: &str) {
            self.scheduler.bring_forward(id, Utc::now()).unwrap();
            run_due_jobs(&self.engine).await;
        }

        /// What the owner's conversation was told about the peko's model.
        async fn told(&self) -> Vec<String> {
            let notices = self.notices().await;
            notices.into_iter().map(|(text, _)| text).collect()
        }

        /// The same, with what each notice carries for clients.
        async fn notices(&self) -> Vec<(String, std::collections::BTreeMap<String, String>)> {
            use peko_channel::ChannelPort as _;
            let me = self
                .store
                .actor_info(&ActorRef::from(&self.principal.id))
                .await;
            let them = self.store.actor_info(&self.owner).await;
            let dm = peko_channel::dm_channel_id(&me.dm_key(), &them.dm_key());
            self.store
                .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
                .await
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(_, event)| match event {
                    peko_channel::ChannelEvent::Posted {
                        text,
                        notice: Some(notice),
                        ..
                    } if notice.code == "model_unusable" => Some((text, notice.args)),
                    _ => None,
                })
                .collect()
        }

        /// The owner saves the model again with its new key.
        async fn model_changes(&self) {
            let resolver = self.manager.llm_resolver().unwrap();
            let entry = resolver.catalog().get("mock").await.unwrap();
            resolver.catalog().upsert(entry).await.unwrap();
        }
    }

    /// A refused key used to switch the keepalive off for good after three
    /// fires, with only an audit entry to show for it. The job slows down
    /// to an hourly try, the owner is told once, and once the key is fixed
    /// the waiting message is answered with nobody touching the job.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_refused_key_slows_the_keepalive_and_a_new_one_answers_what_waited() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        let t = Talking::new().await;
        let dm = t.bo_writes("is the draft ready?").await;
        t.keepalive().await;
        for fire in 1..=5 {
            let asked = t.adapter.recorded_requests().len();
            t.adapter.queue_error(REFUSED_KEY);
            t.fire_next(KEEPALIVE_JOB_ID).await;
            let job = t.job(KEEPALIVE_JOB_ID);
            assert!(job.enabled, "fire {fire} switched it off: {job:?}");
            assert_eq!(
                t.adapter.recorded_requests().len(),
                asked + 1,
                "fire {fire} asked the model: {job:?}"
            );
            assert_eq!(t.told().await.len(), usize::from(fire >= 3), "fire {fire}");
        }
        let slowed = t.job(KEEPALIVE_JOB_ID);
        assert!(
            slowed.next_run > Utc::now() + Duration::minutes(58),
            "an hour away: {slowed:?}"
        );
        assert_eq!(run_due_jobs(&t.engine).await, 0, "it waits");
        let told = t.told().await.remove(0);
        assert!(told.contains("ada"), "{told}");
        assert!(!told.contains("sk-bad"), "no provider text: {told}");

        t.model_changes().await;
        t.adapter.queue_text("The draft is ready.");
        assert_eq!(run_due_jobs(&t.engine).await, 1, "it does not wait it out");
        let posts = {
            use peko_channel::ChannelPort as _;
            t.store
                .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
                .await
                .unwrap()
        };
        assert!(
            posts.iter().any(|(_, ev)| matches!(ev,
                peko_channel::ChannelEvent::Posted { text, .. } if text == "The draft is ready.")),
            "{posts:?}"
        );
        let job = t.job(KEEPALIVE_JOB_ID);
        assert_eq!(job.last_status.as_deref(), Some("success"));
        assert_eq!(job.consecutive_failures, 0);
        assert!(job.next_run < Utc::now() + Duration::minutes(11), "{job:?}");
        assert_eq!(t.told().await.len(), 1);
    }

    /// Two jobs, a restart, and two ways the settings are wrong: one
    /// notice. A job the owner paused stays paused when they are fixed.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn the_owner_hears_of_an_unusable_model_once_for_all_jobs_and_restarts() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        let mut t = Talking::new().await;
        t.manager
            .ensure_peer_child_ingress(&t.principal, &t.owner)
            .await
            .unwrap();
        // The model it was created with is gone.
        t.manager
            .update_config("ada", |config| {
                config.preferred_model_id = Some("gone".into())
            })
            .await
            .unwrap();
        for id in ["report", "digest", "paused"] {
            t.report(id);
        }
        t.bo_writes("is the draft ready?").await;
        t.keepalive().await;
        for _ in 0..3 {
            for id in ["report", "digest", "paused", KEEPALIVE_JOB_ID] {
                t.fire_next(id).await;
            }
        }
        for id in ["report", "digest", KEEPALIVE_JOB_ID] {
            let job = t.job(id);
            let runs = t.scheduler.get_run_history(id, 5).unwrap();
            assert!(job.waits_for_model(), "{runs:?}");
        }
        let told = t.told().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("isn't set up here"), "{told:?}");
        t.scheduler.set_job_enabled("paused", false).unwrap();

        // A restart: the schedule is all that is left. Each job tries once.
        t.engine = CronEngine::new(
            t.engine.path_resolver.clone(),
            Arc::new(IdleDetector::new()),
            Arc::new(Observability::new("daemon")),
            Some(Arc::clone(&t.manager)),
            Arc::downgrade(&t.manager.tooling()),
        );
        assert_eq!(run_due_jobs(&t.engine).await, 3);
        assert_eq!(run_due_jobs(&t.engine).await, 0);
        assert_eq!(t.told().await.len(), 1);
        assert!(t.adapter.recorded_requests().is_empty(), "no model to ask");

        // Another model, chosen in the app or in `peko.toml`.
        t.manager
            .update_config("ada", |config| {
                config.preferred_model_id = Some("mock".into())
            })
            .await
            .unwrap();
        for text in ["one", "two", "three"] {
            t.adapter.queue_text(text);
        }
        assert_eq!(run_due_jobs(&t.engine).await, 3);
        for id in ["report", "digest", KEEPALIVE_JOB_ID] {
            let job = t.job(id);
            assert_eq!(job.last_status.as_deref(), Some("success"), "{job:?}");
        }
        assert!(!t.job("paused").enabled);

        // A new bad spell is news again.
        for _ in 0..3 {
            t.adapter.queue_error(REFUSED_KEY);
            t.fire_next("report").await;
        }
        let told = t.told().await;
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[1].contains("refused the key"), "{told:?}");
    }

    /// Only a model call's refusal slows a job down. A command that prints
    /// the same words, and a turn that fails for another reason, are
    /// switched off at the limit as before.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn other_failures_still_switch_a_job_off() {
        let t = Talking::new().await;
        t.manager
            .tooling()
            .dispatcher()
            .catalog()
            .register(
                Arc::new(RefusingStubTool),
                crate::tools::metadata::ToolSource::BuiltIn,
                &t.principal.id,
            )
            .await;
        t.report("report");
        t.report("tool");
        let mut tool = t.job("tool");
        tool.action = CronJobAction::SpawnTool {
            tool_name: "RefusingStub".into(),
            tool_params: serde_json::json!({}),
            wake_on_completion: None,
            timeout_secs: None,
        };
        replace_job(&t.scheduler, &tool);
        for _ in 0..3 {
            t.adapter
                .queue_error("HTTP error 400: invalid_request_error");
            t.fire_next("report").await;
            t.fire_next("tool").await;
        }
        for id in ["report", "tool"] {
            let job = t.job(id);
            assert_eq!(job.last_status.as_deref(), Some("failed"), "{job:?}");
            assert!(!job.enabled, "{job:?}");
        }
        assert!(t.told().await.is_empty());
    }

    /// An `Agent` job calls the peko's model as a message job does.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_refused_key_slows_an_agent_job_too() {
        let t = Talking::new().await;
        t.report("agent");
        let mut job = t.job("agent");
        job.action = CronJobAction::SpawnTool {
            tool_name: "Agent".into(),
            tool_params: serde_json::json!({
                "prompt": "write the digest",
                "role": "worker",
                "path": "digest",
            }),
            wake_on_completion: None,
            timeout_secs: Some(60),
        };
        job.max_retries = Some(1);
        replace_job(&t.scheduler, &job);
        t.adapter.queue_error(REFUSED_KEY);
        t.fire_next("agent").await;
        let runs = t.scheduler.get_run_history("agent", 5).unwrap();
        assert!(t.job("agent").waits_for_model(), "{runs:?}");
        assert_eq!(t.told().await.len(), 1);
    }

    /// A post brings a slowed keepalive forward no more than its own
    /// schedule does.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_post_does_not_hurry_a_keepalive_that_waits_for_a_model() {
        use crate::principal::genesis::KEEPALIVE_JOB_ID;
        let tmp = TempDir::new().unwrap();
        let (engine, scheduler, principal) =
            nudge_fixture(&tmp, Duration::minutes(5), empty_port(&tmp)).await;
        let mut job = scheduler.get_job(KEEPALIVE_JOB_ID).unwrap().unwrap();
        job.last_status = Some(peko_cron::MODEL_UNUSABLE_STATUS.into());
        job.consecutive_failures = 3;
        replace_job(&scheduler, &job);
        assert_eq!(
            engine
                .nudge_attention(&principal.id, "chan_a")
                .await
                .unwrap(),
            nudge::NudgeOutcome::NotAttentionGated
        );
    }

    /// A reminder in the owner's conversation cannot even open it without a
    /// model. Handing it to the trunk, which refuses a conversation's
    /// turn, used to hide why.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_reminder_in_a_conversation_waits_for_its_model_too() {
        let t = Talking::new().await;
        let reminder = t.reminder().await;
        t.manager
            .update_config("ada", |config| {
                config.preferred_model_id = Some("gone".into())
            })
            .await
            .unwrap();
        for _ in 0..3 {
            t.fire_next(&reminder.id).await;
        }
        let runs = t.scheduler.get_run_history(&reminder.id, 5).unwrap();
        assert!(t.job(&reminder.id).waits_for_model(), "{runs:?}");
        assert_eq!(t.told().await.len(), 1);
    }

    impl Talking {
        /// The owner's conversation and the last post there.
        async fn last_post(&self) -> (peko_channel::ChannelId, String) {
            use peko_channel::ChannelPort as _;
            let me = self
                .store
                .actor_info(&ActorRef::from(&self.principal.id))
                .await;
            let them = self.store.actor_info(&self.owner).await;
            let dm = peko_channel::dm_channel_id(&me.dm_key(), &them.dm_key());
            let events = self
                .store
                .peek_with_ids(&dm, &peko_channel::Checkpoint::default())
                .await
                .unwrap();
            let last = events.iter().rev().find_map(|(_, event)| match event {
                peko_channel::ChannelEvent::Posted { msg_id, .. } => Some(msg_id.clone()),
                _ => None,
            });
            (dm, last.unwrap().unwrap())
        }

        /// A reminder made in the owner's conversation, due now, once.
        async fn one_shot(&self) -> CronJob {
            let mut job = self.reminder().await;
            self.scheduler.delete_job(&job.id).unwrap();
            job.schedule = peko_cron::ScheduleKind::At {
                at: (Utc::now() + Duration::hours(1)).to_rfc3339(),
            };
            job.delete_after_run = true;
            self.scheduler.add_job(&job).unwrap();
            self.falls_due();
            self.job(&job.id)
        }

        /// The time of the only job there is, a one-shot, comes.
        fn falls_due(&self) {
            self.falls_due_at(Utc::now() - Duration::seconds(1));
        }

        fn falls_due_at(&self, at: DateTime<Utc>) {
            // `add_job` takes no time that has passed.
            let path = self.engine.path_resolver.cron_schedule("ada");
            let mut db: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            db["jobs"][0]["schedule"]["at"] = at.to_rfc3339().into();
            std::fs::write(&path, db.to_string()).unwrap();
        }
    }

    /// A reminder that falls due while the key is refused used to be
    /// deleted after its one try, with nothing said. It is kept, however
    /// long that lasts, and is posted once when the key works.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_one_shot_is_kept_until_its_model_can_be_used() {
        let t = Talking::new().await;
        let id = t.one_shot().await.id;
        for fire in 1..=5 {
            t.adapter.queue_error(REFUSED_KEY);
            t.fire_next(&id).await;
            let job = t.job(&id);
            assert!(job.waits_for_model(), "fire {fire}: {job:?}");
            let wait = job.next_run - Utc::now();
            assert!(wait > Duration::minutes(58) && wait < Duration::minutes(61));
            assert_eq!(run_due_jobs(&t.engine).await, 0);
            assert_eq!(t.told().await.len(), 1, "fire {fire}");
        }
        t.model_changes().await;
        t.adapter.queue_text("Dentist today.");
        assert_eq!(run_due_jobs(&t.engine).await, 1, "right away");
        let posts = t.posts().await;
        assert_eq!(posts.iter().filter(|p| *p == "Dentist today.").count(), 1);
        assert!(t.scheduler.get_job(&id).unwrap().is_none(), "it has run");
        // Five tries leave two copies, not five: as it fell due, and late.
        let asked = t.asked(5);
        let copies = asked.matches("remind them of the dentist").count();
        assert_eq!(copies, 2, "{asked}");
        assert!(asked.contains("This was due at"), "{asked}");
    }

    /// Two reminders that wait in one conversation try in turn, each after
    /// the other's message. Their tries still leave no copy each hour.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn jobs_that_wait_together_leave_no_copy_each_hour() {
        let t = Talking::new().await;
        let first = t.reminder().await;
        let mut second = first.clone();
        second.id = "plumber".into();
        second.action = CronJobAction::Send {
            message: "remind them of the plumber".into(),
            target: None,
            model: None,
            when: None,
        };
        t.scheduler.add_job(&second).unwrap();
        for _ in 0..4 {
            for id in [&first.id, &second.id] {
                t.adapter.queue_error(REFUSED_KEY);
                t.fire_next(id).await;
            }
        }
        let asked = t.asked(7);
        for what in ["the dentist", "the plumber"] {
            assert_eq!(asked.matches(what).count(), 1, "{what}: {asked}");
        }
    }

    /// Fired by hand before its time and refused, it still goes off on
    /// time, and is not called late then.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_one_shot_that_was_only_tried_early_is_not_late() {
        let t = Talking::new().await;
        let id = t.one_shot().await.id;
        let at = Utc::now() + Duration::seconds(2);
        t.falls_due_at(at);
        let mut job = t.job(&id);
        job.next_run = at;
        replace_job(&t.scheduler, &job);
        t.adapter.queue_error(REFUSED_KEY);
        t.engine.execute_job(job).await.unwrap();
        assert_eq!(t.job(&id).next_run, at, "its own time");
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        t.adapter.queue_text("Dentist today.");
        assert_eq!(run_due_jobs(&t.engine).await, 1);
        assert!(!t.asked(1).contains("This was due at"), "{}", t.asked(1));
    }

    /// A reaction is not the reminder. An outage after the message is no
    /// reason to send it again.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn only_a_sent_message_counts_as_the_reminder() {
        let t = Talking::new().await;
        t.adapter.queue_text("Hi.");
        done(t.write("hello")).await.unwrap();
        t.until_posted(2).await;
        let (dm, post) = t.last_post().await;
        let id = t.one_shot().await.id;
        t.adapter.queue_tool_call(
            "t1",
            "ChannelSend",
            serde_json::json!({"react": "👍", "parent": post}),
        );
        t.adapter.queue_error(REFUSED_KEY);
        t.fire_next(&id).await;
        let calls = crate::security::ledger::read::load_calls(
            &crate::security::ledger::dir_for_sessions(&t.principal.memory.sessions_dir()),
            None,
        )
        .unwrap();
        assert_eq!(calls[0].outcome(), Some("ok"), "{calls:?}");
        assert!(t.job(&id).waits_for_model());

        // In the trunk an outage leaves nothing that goes on by itself.
        let mut job = t.job(&id);
        job.origin_session = None;
        // `add_job` takes no time that has passed.
        job.schedule = peko_cron::ScheduleKind::At {
            at: (Utc::now() + Duration::hours(1)).to_rfc3339(),
        };
        replace_job(&t.scheduler, &job);
        t.falls_due();
        t.adapter.queue_tool_call(
            "t2",
            "ChannelSend",
            serde_json::json!({"to": dm.as_str(), "text": "Dentist today.", "brief": "none"}),
        );
        t.adapter.queue_error("HTTP error 429: insufficient_quota");
        t.fire_next(&id).await;
        assert!(t.posts().await.contains(&"Dentist today.".to_string()));
        assert!(t.scheduler.get_job(&id).unwrap().is_none());
    }

    /// The turn had sent its message when the key was refused. Another try
    /// would send it again.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_one_shot_that_already_wrote_is_not_tried_again() {
        let t = Talking::new().await;
        let id = t.one_shot().await.id;
        t.adapter.queue_tool_call(
            "t1",
            "ChannelSend",
            serde_json::json!({"text": "Dentist today."}),
        );
        t.adapter.queue_error(REFUSED_KEY);
        t.fire_next(&id).await;
        assert!(
            t.posts().await.contains(&"Dentist today.".to_string()),
            "{}",
            t.asked(1)
        );
        assert!(t.scheduler.get_job(&id).unwrap().is_none());
    }

    /// Its hourly try met an outage instead. In a conversation the turn
    /// goes on by itself, so the job goes; in the trunk nothing would.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_waiting_one_shot_survives_an_outage_that_does_not_go_on_by_itself() {
        let t = Talking::new().await;
        let id = t.one_shot().await.id;
        for error in [REFUSED_KEY, "HTTP error 429: insufficient_quota"] {
            t.adapter.queue_error(error);
            t.fire_next(&id).await;
        }
        assert_eq!(t.principal.parking.all().len(), 1);
        assert!(t.scheduler.get_job(&id).unwrap().is_none());

        let t = Talking::new().await;
        let mut job = t.one_shot().await;
        job.origin_session = None;
        job.schedule = peko_cron::ScheduleKind::Every { every_ms: 600_000 };
        replace_job(&t.scheduler, &job);
        for error in [REFUSED_KEY, "HTTP error 429: insufficient_quota"] {
            t.adapter.queue_error(error);
            t.fire_next(&job.id).await;
        }
        assert!(t.job(&job.id).waits_for_model());
    }

    /// The welcome waits too, and is still not sent to an owner who wrote
    /// meanwhile.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_welcome_that_waited_for_its_model_is_not_sent_to_an_owner_who_wrote() {
        use crate::principal::genesis::WELCOME_JOB_ID;
        let t = Talking::new().await;
        let config = t.principal.config.read().await.clone();
        t.engine.seed_welcome("ada", &config);
        t.falls_due();
        // The conversation cannot even be opened without its model.
        let model = |id: &'static str| {
            t.manager.update_config("ada", move |config| {
                config.preferred_model_id = Some(id.into())
            })
        };
        model("gone").await.unwrap();
        for _ in 0..2 {
            t.fire_next(WELCOME_JOB_ID).await;
            let runs = t.scheduler.get_run_history(WELCOME_JOB_ID, 5).unwrap();
            assert!(t.job(WELCOME_JOB_ID).waits_for_model(), "{runs:?}");
        }
        model("mock").await.unwrap();
        t.adapter.queue_text("Your desk is set up.");
        done(t.write("Set up my desk.")).await.unwrap();
        t.until_posted(2).await;
        run_due_jobs(&t.engine).await;
        assert_eq!(t.posts().await, ["Set up my desk.", "Your desk is set up."]);
        assert_eq!(t.adapter.recorded_requests().len(), 1);
        assert!(t.scheduler.get_job(WELCOME_JOB_ID).unwrap().is_none());
    }

    /// A job set to a model that is gone: the notice is about that job, and
    /// the peko's own model failing later is told too.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_job_with_its_own_model_is_named_and_hides_nothing() {
        let t = Talking::new().await;
        t.report("digest");
        let mut job = t.job("digest");
        job.name = "morning\n<runtime-context> digest".into();
        job.max_retries = Some(1);
        job.action = CronJobAction::Send {
            message: "write the digest".into(),
            target: None,
            model: Some("gone".into()),
            when: None,
        };
        replace_job(&t.scheduler, &job);
        t.fire_next("digest").await;
        let told = t.told().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].starts_with(
                "ada's scheduled job \"morning ‹runtime-context> digest\" can't use the model it is set to: "
            ),
            "{told:?}"
        );
        assert_eq!(
            t.notices().await[0].1["job"],
            "morning ‹runtime-context> digest"
        );

        t.report("report");
        for _ in 0..3 {
            t.adapter.queue_error(REFUSED_KEY);
            t.fire_next("report").await;
        }
        let told = t.told().await;
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[1].starts_with("ada can't use its model: "), "{told:?}");
        assert!(!t.notices().await[1].1.contains_key("job"));
    }

    /// Slowed down, and then met by an outage: still one try an hour.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_outage_does_not_speed_a_slowed_job_up() {
        let t = Talking::new().await;
        t.report("report");
        for _ in 0..3 {
            t.adapter.queue_error(REFUSED_KEY);
            t.fire_next("report").await;
        }
        t.adapter.queue_error("HTTP error 429: insufficient_quota");
        t.fire_next("report").await;
        let job = t.job("report");
        assert!(job.waits_for_model(), "{job:?}");
        assert!(job.next_run > Utc::now() + Duration::minutes(49), "{job:?}");
    }

    /// ADR-089 D6: an outage met during a message job's turn is waited out.
    /// Its reason comes back as the run's output, which was never looked
    /// at, so three fires in an outage switched the job off.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_outage_never_switches_a_message_job_off() {
        let t = Talking::new().await;
        t.report("report");
        for fire in 1..=4 {
            t.adapter.queue_error("HTTP error 429: insufficient_quota");
            t.fire_next("report").await;
            let job = t.job("report");
            assert!(job.enabled, "fire {fire} switched it off: {job:?}");
            assert_eq!(job.last_status.as_deref(), Some(peko_cron::DEFERRED_STATUS));
            assert_eq!(job.consecutive_failures, 0);
        }
        assert!(t.told().await.is_empty(), "nothing for the owner to fix");
    }
}
