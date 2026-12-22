//! `ToolDispatcher` — the single tool-execution point (ADR-066 D2).
//!
//! One function executes a tool call: builds the `ToolContext`
//! (principal/session/agent identity, abort receiver), applies the
//! execution timeout and panic isolation + background detach (the
//! behavior kept from `transport::async_router`), bridges abort
//! signals, writes the call to its principal's tool ledger (ADR-079), and
//! emits the `tool.call` audit event. Tool-call hooks were retired with the
//! other older hook points (ADR-143): hooks run at a turn's edges.
//!
//! Replaces the P2 stack (`BuiltinExecuteHandler` + `WorkspaceHookDispatcher`
//! priority dispatch + companion-hook codegen) for the execution path:
//! tools dispatch straight from the [`ToolCatalog`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use futures::FutureExt;
use serde_json::Value;
use tracing::{debug, warn};

use peko_engine::ToolCallSpec;
use peko_tools_core::{ActingFor, ToolInterruptNotice};

use crate::extensions::framework::transport::async_router::{
    AsyncExecutionRouter, ToolExecutionContext,
};
use crate::security::ledger::{self, redact::Redactor, Ledger, Outcome};
use crate::tools::catalog::ToolCatalog;

/// What [`ToolDispatcher::screen_hot_memory`] decided.
enum MemoryScreen {
    /// Nothing held back: the write goes ahead as asked.
    Pass,
    /// The write was filed for the owner and nothing of it applied, or
    /// filing failed: the call's result.
    Done(Dispatched),
}

/// The single tool-execution point. Cheap to clone (every field is an
/// `Arc`).
#[derive(Clone)]
pub struct ToolDispatcher {
    run_binding: std::sync::Weak<crate::tools::runtime::ToolingRuntime>,
    catalog: Arc<ToolCatalog>,
    router: Arc<AsyncExecutionRouter>,
    audit: Option<Arc<peko_observability::Observability>>,
    /// Each principal's Async runtime and executor, bound at installation.
    /// Calls from a bound principal get a background spawner on their
    /// context and route through that principal's executor, so all of the
    /// principal's background work — Async spawn, a tool starting itself,
    /// a call detached on timeout — registers in its one task registry.
    /// Shared with run overlays.
    principal_async: Arc<
        std::sync::RwLock<std::collections::HashMap<peko_subject::PrincipalId, PrincipalAsync>>,
    >,
    /// Each principal's workspace root, bound when its tool bag is
    /// installed. The ADR-078 path floor confines and protects against
    /// it. Shared with run overlays.
    principal_workspaces: Arc<
        std::sync::RwLock<std::collections::HashMap<peko_subject::PrincipalId, std::path::PathBuf>>,
    >,
    /// The ADR-078 D7 policy gate, bound by the daemon. Unbound, a call
    /// that needs review is refused. Shared with run overlays.
    policy_gate: Arc<std::sync::RwLock<Option<Arc<dyn crate::security::judge::PolicyGate>>>>,
    /// Recent review verdicts per `(actor, call digest)`, so a run
    /// repeating a call does not pay for a second review.
    review_cache: Arc<
        std::sync::Mutex<
            std::collections::HashMap<
                String,
                (std::time::Instant, crate::security::judge::Verdict),
            >,
        >,
    >,
    /// Each principal's tool ledger (ADR-079), bound with its services.
    /// A principal without one (tests, the system principal) is audited
    /// only globally. Shared with run overlays.
    /// Each principal's change log (ADR-117).
    changes: Arc<
        std::sync::RwLock<
            std::collections::HashMap<
                peko_subject::PrincipalId,
                Arc<crate::tools::changes::ChangeLog>,
            >,
        >,
    >,
    ledgers:
        Arc<std::sync::RwLock<std::collections::HashMap<peko_subject::PrincipalId, Arc<Ledger>>>>,
    /// Principals whose ledger could not be opened: their calls are
    /// treated as failed ledger writes (ADR-079 D5), never as unledgered.
    unledgered: Arc<std::sync::RwLock<std::collections::HashSet<peko_subject::PrincipalId>>>,
    /// Redacts ledger params and excerpts; the daemon binds the runtime's
    /// known secrets. Shared with run overlays.
    redactor: Arc<Redactor>,
}

/// How long a review verdict is reused for the same actor and call.
const REVIEW_CACHE_TTL: std::time::Duration = std::time::Duration::from_mins(10);

/// A principal's Async runtime and the executor behind it.
#[derive(Clone)]
struct PrincipalAsync {
    runtime: crate::tools::builtin::SharedAsyncRuntime,
    executor: Arc<crate::async_exec::executor::AsyncExecutor>,
}

impl std::fmt::Debug for ToolDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolDispatcher")
            .field("has_audit_sink", &self.audit.is_some())
            .finish()
    }
}

impl ToolDispatcher {
    /// Rebind lookup while retaining the same router and audit sink.
    pub(crate) fn with_catalog(
        &self,
        catalog: Arc<ToolCatalog>,
        run_binding: std::sync::Weak<crate::tools::runtime::ToolingRuntime>,
    ) -> Self {
        Self {
            run_binding,
            catalog,
            ..self.clone()
        }
    }
    /// Compose the dispatcher over the catalog + the
    /// timeout/detach router. `audit` is the observability hub the
    /// `tool.call` event lands on (`None` for tests / standalone
    /// contexts — execution is unaffected).
    #[must_use]
    pub fn new(
        catalog: Arc<ToolCatalog>,
        router: Arc<AsyncExecutionRouter>,
        audit: Option<Arc<peko_observability::Observability>>,
    ) -> Self {
        Self {
            run_binding: std::sync::Weak::new(),
            catalog,
            router,
            audit,
            principal_async: Arc::default(),
            principal_workspaces: Arc::default(),
            policy_gate: Arc::default(),
            review_cache: Arc::default(),
            ledgers: Arc::default(),
            changes: Arc::default(),
            unledgered: Arc::default(),
            redactor: Arc::default(),
        }
    }

    /// What the owner's `ACCESS.toml` gives `stamp` (ADR-113). `None`
    /// for a run the file does not bind (owner and trusted runs); an
    /// untrusted run without a workspace reaches nothing shared.
    pub(crate) fn visitor_reach(
        &self,
        workspace: Option<&std::path::Path>,
        stamp: &peko_tools_core::ActingFor,
    ) -> Option<crate::security::access::Reach> {
        if !stamp.is_untrusted() {
            return None;
        }
        let Some(workspace) = workspace else {
            return Some(crate::security::access::Reach::none());
        };
        let gate = self.policy_gate();
        let same_actor = |a: &str, b: &str| match &gate {
            Some(gate) => gate.same_actor(a, b),
            None => crate::security::judge::same_canonical_actor(a, b),
        };
        // ADR-134 `[mine]`: the owner's other pekos hosted here.
        let mine = self
            .principal_of_workspace(workspace)
            .is_some_and(|me| crate::security::owners::is_mine(&me, &stamp.actor, &same_actor));
        Some(
            crate::security::access::Access::load(workspace).for_stamp_mine(
                stamp,
                mine,
                &same_actor,
            ),
        )
    }

    /// The principal whose bound workspace is `workspace`.
    fn principal_of_workspace(&self, workspace: &std::path::Path) -> Option<String> {
        self.principal_workspaces
            .read()
            .ok()?
            .iter()
            .find(|(_, ws)| ws.as_path() == workspace)
            .map(|(id, _)| id.0.clone())
    }

    /// [`Self::visitor_reach`] for `principal`'s bound workspace.
    pub(crate) fn visitor_reach_for(
        &self,
        principal: &peko_subject::PrincipalId,
        stamp: &peko_tools_core::ActingFor,
    ) -> Option<crate::security::access::Reach> {
        self.visitor_reach(self.workspace_for(principal).as_deref(), stamp)
    }

    /// What to do with a call the owner's `ACCESS.toml` does not list for
    /// this visitor (ADR-113 D10). `None`: the owner approved this very
    /// call, and it goes on. Otherwise the refusal, or — when the
    /// visitor's rule says so — the request filed for the owner.
    async fn unlisted(
        &self,
        call: &ToolCallSpec,
        stamp: &peko_tools_core::ActingFor,
        gated: &crate::security::judge::GatedCall,
        reach: Option<&crate::security::access::Reach>,
        reason: &str,
        grant: &crate::security::access::Grant,
    ) -> Option<Dispatched> {
        let gate = self.policy_gate();
        if let Some(gate) = &gate {
            if gate.is_approved_replay(gated).await {
                return None;
            }
        }
        let reason = reason.trim_end_matches('.');
        // ADR-134: a tool whose cell is `ask` goes to the owner whatever the
        // column's `unlisted` says.
        let asks = reach.is_some_and(|reach| {
            reach.rule.ask_owner || reach.rule.ask_tools.contains(&call.tool_name)
        });
        match gate.filter(|_| asks) {
            Some(gate) => {
                let why = format!(
                    "their rule in ACCESS.toml does not include {}",
                    grant.describe()
                );
                Some(awaiting_owner(
                    gate.ask_owner_for(gated, &why, grant).await,
                    &why,
                ))
            }
            None => {
                let reason =
                    format!("{reason}. This conversation's requests are not sent to the owner.");
                self.emit_floor_denial(call, stamp, &reason).await;
                Some(Dispatched::refused(
                    format!("Error: {reason}"),
                    Outcome::FloorDenied,
                ))
            }
        }
    }

    /// The deny cell an owner-standing run meets (ADR-134 D6), as the
    /// refusal it reads.
    fn owner_column_denial(
        &self,
        workspace: &std::path::Path,
        stamp: &peko_tools_core::ActingFor,
        resources: &[(String, Option<String>)],
    ) -> Option<String> {
        let access = crate::security::access::Access::load(workspace);
        if access.error.is_some() {
            return None;
        }
        let gate = self.policy_gate();
        let same_actor = |a: &str, b: &str| match &gate {
            Some(gate) => gate.same_actor(a, b),
            None => crate::security::judge::same_canonical_actor(a, b),
        };
        let cleared = stamp.actor != "runtime"
            && access
                .matrix
                .has_owner_clearance(&stamp.actor, false, &same_actor);
        let who = crate::security::matrix::Who {
            actor: &stamp.actor,
            conversation: stamp.compartment.channel(),
            mine: false,
            same_actor: &same_actor,
        };
        let now = chrono::Utc::now();
        resources.iter().find_map(|(resource, kind)| {
            let (cell, from) =
                access
                    .matrix
                    .owner_trust_denial(!cleared, &who, resource, kind.as_deref(), now)?;
            Some(if cleared {
                format!(
                    "`{resource}` is not available while acting for {}: the owner's \
                     ACCESS.toml gives them the owner's clearance but sets `{resource}` to \
                     `{}` ({}).",
                    stamp.actor,
                    cell.as_str(),
                    from.describe()
                )
            } else {
                format!(
                    "`{resource}` is turned off for this peko: your ACCESS.toml sets it to \
                     `{}` ({}). Change it with `Access set` if you want it back.",
                    cell.as_str(),
                    from.describe()
                )
            })
        })
    }

    /// A visitor run's part cell (ADR-134 D4): `allow`/`review` go on,
    /// `ask` goes to the owner, `deny` is refused. A tool reached only
    /// through its parts refuses the parts nobody listed.
    async fn part_check(
        &self,
        call: &ToolCallSpec,
        stamp: &peko_tools_core::ActingFor,
        gated: &crate::security::judge::GatedCall,
        reach: &crate::security::access::Reach,
        tool_name: &str,
        resources: &[(String, Option<String>)],
    ) -> Option<Dispatched> {
        use crate::security::matrix::Cell;
        if reach.rule.ask_tools.iter().any(|t| t == tool_name) {
            let mut ask = reach.clone();
            ask.rule.ask_owner = true;
            let reason = format!(
                "`{tool_name}` needs the owner's yes for {}",
                crate::security::floor::shown_actor(&stamp.actor)
            );
            let grant = crate::security::access::Grant::Tool(tool_name.to_string());
            return self
                .unlisted(call, stamp, gated, Some(&ask), &reason, &grant)
                .await;
        }
        let (part, _) = resources
            .iter()
            .find(|(r, _)| r.contains(':') && !r.starts_with("mcp:"))?;
        let grant = crate::security::access::Grant::Part(part.clone());
        let who = crate::security::floor::shown_actor(&stamp.actor);
        match reach.rule.part_cell(part) {
            Some(cell) if cell.runs() => None,
            None if reach.rule.allows_tool(tool_name) => None,
            Some(Cell::Ask) => {
                let mut ask = reach.clone();
                ask.rule.ask_owner = true;
                let reason = format!("`{part}` needs the owner's yes for {who}");
                self.unlisted(call, stamp, gated, Some(&ask), &reason, &grant)
                    .await
            }
            Some(_) => {
                let reason = format!(
                    "`{part}` is not available while acting for {who}: the owner's ACCESS.toml \
                     denies it."
                );
                self.emit_floor_denial(call, stamp, &reason).await;
                Some(Dispatched::refused(
                    format!("Error: {reason}"),
                    Outcome::FloorDenied,
                ))
            }
            None => {
                let reason = format!(
                    "`{part}` is not available while acting for {who}: the owner's ACCESS.toml \
                     lists other parts of `{tool_name}` for this visitor, not this one"
                );
                self.unlisted(call, stamp, gated, Some(reach), &reason, &grant)
                    .await
            }
        }
    }

    /// Bind the ADR-078 D7 policy gate.
    pub fn set_policy_gate(&self, gate: Arc<dyn crate::security::judge::PolicyGate>) {
        *self.policy_gate.write().expect("policy gate lock poisoned") = Some(gate);
    }

    /// The bound policy gate, if any.
    pub fn policy_gate(&self) -> Option<Arc<dyn crate::security::judge::PolicyGate>> {
        self.policy_gate
            .read()
            .expect("policy gate lock poisoned")
            .clone()
    }

    /// The gate's verdict on `call`: approved replays pass, recent
    /// verdicts are reused, and an unbound gate refuses.
    async fn review(
        &self,
        call: &crate::security::judge::GatedCall,
    ) -> crate::security::judge::Verdict {
        use crate::security::judge::Verdict;
        let Some(gate) = self.policy_gate() else {
            return Verdict::Deny("no policy reviewer is configured on this runtime".into());
        };
        if gate.is_approved_replay(call).await {
            return Verdict::Allow;
        }
        let key = format!("{}|{}", call.stamp.actor, call.digest());
        {
            let mut cache = self.review_cache.lock().expect("review cache poisoned");
            cache.retain(|_, (at, _)| at.elapsed() < REVIEW_CACHE_TTL);
            if let Some((_, verdict)) = cache.get(&key) {
                return verdict.clone();
            }
        }
        let verdict = gate.review(call).await;
        if !matches!(verdict, Verdict::AskOwner(_)) {
            self.review_cache
                .lock()
                .expect("review cache poisoned")
                .insert(key, (std::time::Instant::now(), verdict.clone()));
        }
        verdict
    }

    /// Bind `principal`'s workspace root for the ADR-078 path floor.
    pub(crate) fn bind_workspace(
        &self,
        principal: peko_subject::PrincipalId,
        workspace: std::path::PathBuf,
    ) {
        self.principal_workspaces
            .write()
            .expect("principal workspaces lock poisoned")
            .insert(principal, workspace);
    }

    fn workspace_for(&self, principal: &peko_subject::PrincipalId) -> Option<std::path::PathBuf> {
        self.principal_workspaces
            .read()
            .expect("principal workspaces lock poisoned")
            .get(principal)
            .cloned()
    }

    /// Bind `principal`'s Async runtime (its background spawner) and the
    /// executor behind it (where its calls route).
    pub(crate) fn bind_async_runtime(
        &self,
        principal: peko_subject::PrincipalId,
        runtime: crate::tools::builtin::SharedAsyncRuntime,
        executor: Arc<crate::async_exec::executor::AsyncExecutor>,
    ) {
        self.principal_async
            .write()
            .expect("principal async lock poisoned")
            .insert(principal, PrincipalAsync { runtime, executor });
    }

    /// Bind `principal`'s change log in `dir` for its `workspace`
    /// (ADR-117). Rebinding to the same directory is a no-op.
    pub(crate) fn bind_changes(
        &self,
        principal: &peko_subject::PrincipalId,
        dir: &std::path::Path,
        workspace: &std::path::Path,
    ) -> Result<()> {
        if self
            .changes(principal)
            .is_some_and(|bound| bound.dir() == dir && bound.workspace() == workspace)
        {
            return Ok(());
        }
        let opened = Arc::new(crate::tools::changes::ChangeLog::open(dir, workspace)?);
        self.changes
            .write()
            .expect("changes lock poisoned")
            .insert(principal.clone(), opened);
        Ok(())
    }

    /// `principal`'s bound change log.
    pub(crate) fn changes(
        &self,
        principal: &peko_subject::PrincipalId,
    ) -> Option<Arc<crate::tools::changes::ChangeLog>> {
        self.changes
            .read()
            .expect("changes lock poisoned")
            .get(principal)
            .cloned()
    }

    /// Bind `principal`'s tool ledger in `dir` (ADR-079). Rebinding to
    /// the same directory is a no-op.
    pub(crate) fn bind_ledger(
        &self,
        principal: &peko_subject::PrincipalId,
        dir: &std::path::Path,
    ) -> Result<()> {
        if self
            .ledger(principal)
            .is_some_and(|bound| bound.dir() == dir)
        {
            return Ok(());
        }
        let opened = match Ledger::open(dir, &principal.0) {
            Ok(opened) => Arc::new(opened),
            Err(e) => {
                self.unledgered
                    .write()
                    .expect("unledgered lock poisoned")
                    .insert(principal.clone());
                return Err(e);
            }
        };
        self.unledgered
            .write()
            .expect("unledgered lock poisoned")
            .remove(principal);
        self.ledgers
            .write()
            .expect("ledgers lock poisoned")
            .insert(principal.clone(), opened);
        Ok(())
    }

    /// `principal`'s bound ledger.
    pub(crate) fn ledger(&self, principal: &peko_subject::PrincipalId) -> Option<Arc<Ledger>> {
        self.ledgers
            .read()
            .expect("ledgers lock poisoned")
            .get(principal)
            .cloned()
    }

    /// The redactor applied to ledger records; also used for anything
    /// else that shows a call's params or result outside the run.
    #[must_use]
    pub fn redactor(&self) -> &Arc<Redactor> {
        &self.redactor
    }

    /// Bind where the ledger redactor learns the runtime's own secrets.
    pub fn set_secret_source(&self, source: Arc<dyn ledger::redact::SecretSource>) {
        self.redactor.set_source(source);
    }

    /// Checkpoint every bound ledger's head into the global audit log
    /// (ADR-079 D5). `force` ignores the hourly cadence (shutdown).
    pub async fn checkpoint_ledgers(&self, force: bool) {
        let ledgers: Vec<Arc<Ledger>> = self
            .ledgers
            .read()
            .expect("ledgers lock poisoned")
            .values()
            .cloned()
            .collect();
        for ledger in ledgers {
            self.checkpoint(&ledger, force).await;
        }
    }

    async fn checkpoint(&self, ledger: &Ledger, force: bool) {
        let (Some(audit), Some((seq, hash))) = (self.audit.as_ref(), ledger.take_checkpoint(force))
        else {
            return;
        };
        let details = serde_json::json!({
            "principal_id": ledger.principal_id(),
            "seq": seq,
            "hash": hash,
        });
        if let Err(e) = audit.audit(ledger::EVENT_CHECKPOINT, None, details).await {
            warn!("failed to checkpoint the tool ledger: {e:#}");
        }
    }

    /// Delete ledger days older than each principal's retention (ADR-079
    /// D7), recording where each pruned chain now starts.
    pub async fn prune_ledgers(&self, retention_days: impl Fn(&peko_subject::PrincipalId) -> u32) {
        let ledgers: Vec<(peko_subject::PrincipalId, Arc<Ledger>)> = self
            .ledgers
            .read()
            .expect("ledgers lock poisoned")
            .iter()
            .map(|(id, ledger)| (id.clone(), Arc::clone(ledger)))
            .collect();
        for (principal, ledger) in ledgers {
            let days = retention_days(&principal).max(1);
            let cutoff = chrono::Utc::now().date_naive() - chrono::Days::new(u64::from(days));
            let dir = ledger.dir().to_path_buf();
            let pruned = tokio::task::spawn_blocking(move || {
                peko_observability::chain::prune_before(&dir, ledger::PREFIX, cutoff)
            })
            .await;
            match pruned {
                Ok(Ok(Some((seq, hash)))) => {
                    if let Some(audit) = self.audit.as_ref() {
                        let details = serde_json::json!({
                            "principal_id": principal.0,
                            "seq": seq,
                            "hash": hash,
                            "before": cutoff.to_string(),
                        });
                        if let Err(e) = audit.audit(ledger::EVENT_PRUNED, None, details).await {
                            warn!("failed to record a ledger prune: {e:#}");
                        }
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => warn!(principal = %principal.0, "tool ledger prune failed: {e:#}"),
                Err(e) => warn!(principal = %principal.0, "tool ledger prune task failed: {e}"),
            }
        }
    }

    fn principal_async(&self, principal: &peko_subject::PrincipalId) -> Option<PrincipalAsync> {
        self.principal_async
            .read()
            .expect("principal async lock poisoned")
            .get(principal)
            .cloned()
    }

    /// The catalog this dispatcher executes against.
    #[must_use]
    pub fn catalog(&self) -> &Arc<ToolCatalog> {
        &self.catalog
    }

    /// The timeout/detach router (for `wait_for_async_tasks`-style
    /// drains at shutdown).
    #[must_use]
    pub fn router(&self) -> &Arc<AsyncExecutionRouter> {
        &self.router
    }

    /// Execute one tool call. Returns the `(display, json, success)`
    /// triplet: an unknown tool, a schema violation, and a tool error
    /// all arrive as `success: false` data, never a transport error;
    /// only dispatcher-internal failures produce `Err`.
    pub async fn execute(&self, call: ToolCallSpec) -> Result<(String, Value, bool)> {
        let start = Instant::now();
        let call_id = format!("call_{}", uuid::Uuid::now_v7().simple());
        let described = self.describe(&call).await;

        // ADR-079 D2: the start record is durable before anything runs,
        // so a call that hangs, crashes the daemon, or is refused still
        // leaves a trace. D5: when it cannot be written, only owner runs
        // proceed.
        let principal = call
            .principal_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(|id| peko_subject::PrincipalId(id.to_owned()));
        let mut ledger = principal.as_ref().and_then(|id| self.ledger(id));
        let unledgered = principal.as_ref().is_some_and(|id| {
            self.unledgered
                .read()
                .expect("unledgered lock poisoned")
                .contains(id)
        });
        if unledgered && ledger.is_none() {
            let e = anyhow::anyhow!("the tool ledger could not be opened");
            self.emit_ledger_failure(&call, &call_id, &e).await;
            if !call.acting_for.as_ref().is_some_and(ActingFor::is_owner) {
                let text =
                    "Error: the tool ledger is unavailable, so this call was not run".to_string();
                return Ok((text.clone(), Value::String(text), false));
            }
        }
        if let Some(bound) = &ledger {
            let record = ledger::start_record(
                &ledger::Start {
                    call_id: &call_id,
                    spec: &call,
                    action: described.action.as_deref(),
                    source: Some(&described.source),
                    params_digest: &described.params_digest,
                },
                &self.redactor,
            );
            if let Err(e) = bound.append(record).await {
                self.emit_ledger_failure(&call, &call_id, &e).await;
                if !call.acting_for.as_ref().is_some_and(ActingFor::is_owner) {
                    let text = "Error: the tool ledger is unavailable, so this call was not run"
                        .to_string();
                    return Ok((text.clone(), Value::String(text), false));
                }
                ledger = None;
            }
        }
        let late = ledger.as_ref().map(|bound| {
            Arc::new(LateEnd::new(
                Arc::clone(bound),
                Arc::clone(&self.redactor),
                call_id.clone(),
            ))
        });

        // ADR-117: what the call changes on disk, for undo.
        let turn = principal.as_ref().and_then(|id| {
            let log = self.changes(id)?;
            let run_id = call.run_id.clone().filter(|r| !r.is_empty())?;
            let stamp = call
                .acting_for
                .clone()
                .unwrap_or_else(ActingFor::unattributed);
            Some((
                log,
                crate::tools::changes::TurnKey {
                    run_id,
                    session_id: call.session_id.clone().filter(|s| !s.is_empty()),
                    channel: stamp.compartment.channel().map(str::to_string),
                    actor: stamp.actor.clone(),
                },
            ))
        });
        let shell_scan = match &turn {
            Some((log, _)) if call.tool_name == "Bash" => {
                let log = Arc::clone(log);
                tokio::task::spawn_blocking(move || log.scan())
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        let recorder = turn
            .as_ref()
            .filter(|_| matches!(call.tool_name.as_str(), "Write" | "Edit"))
            .map(|(log, key)| {
                Arc::new(crate::tools::changes::CallRecorder::new(
                    Arc::clone(log),
                    key.clone(),
                )) as Arc<dyn peko_tools_core::FileChangeSink>
            });
        let mut dispatched = self
            .execute_inner(&call, &call_id, late.clone(), recorder)
            .await;
        if let Some((log, key)) = &turn {
            Self::record_changes(log, key, &call, shell_scan, &dispatched).await;
        }
        // ADR-143 D12: a hook an owner run wrote reports what loaded, or
        // waits for the owner's Confirm.
        if let Ok(done) = dispatched.as_mut() {
            if done.success && matches!(call.tool_name.as_str(), "Write" | "Edit") {
                Self::report_hook_write(&call, done).await;
            }
        }
        let elapsed = start.elapsed();

        let (outcome, success) = match &dispatched {
            Ok(d) => (d.outcome, d.success),
            Err(_) => (Outcome::Error, false),
        };
        if let Some(bound) = &ledger {
            let end = match &dispatched {
                Ok(d) => ledger::End {
                    outcome: d.outcome,
                    duration_ms: Some(elapsed.as_millis() as u64),
                    exit_code: ledger::exit_code(&d.json),
                    task_id: (d.outcome == Outcome::Detached)
                        .then(|| ledger::detached_task_id(&d.json))
                        .flatten(),
                    result: Some(ledger::excerpt(&d.text, &d.json, &self.redactor)),
                    late: false,
                },
                Err(e) => ledger::End {
                    outcome: Outcome::Error,
                    duration_ms: Some(elapsed.as_millis() as u64),
                    exit_code: None,
                    task_id: None,
                    result: Some(ledger::excerpt(
                        &format!("Error: {e:#}"),
                        &Value::Null,
                        &self.redactor,
                    )),
                    late: false,
                },
            };
            if let Err(e) = bound.append(ledger::end_record(&call_id, &end)).await {
                self.emit_ledger_failure(&call, &call_id, &e).await;
            }
            // The detached end is down: the body's own end may follow.
            if let (Some(late), Some(task_id)) = (&late, end.task_id) {
                late.detached(task_id).await;
            }
            self.checkpoint(bound, false).await;
        }
        self.emit_audit(&call, &call_id, &described, outcome, success, elapsed)
            .await;
        dispatched.map(|d| (d.text, d.json, d.success))
    }

    /// The parts of a call's description both logs share: its declared
    /// action, its source, and the digest of its params.
    async fn describe(&self, call: &ToolCallSpec) -> Described {
        let principal = call
            .principal_id
            .as_deref()
            .map(|id| peko_subject::PrincipalId(id.to_owned()))
            .unwrap_or_else(|| peko_subject::PrincipalId::system().clone());
        let metadata = match call.catalog_binding.as_ref().and_then(|binding| {
            binding
                .as_any()
                .downcast_ref::<crate::tools::catalog::CatalogBinding>()
        }) {
            Some(binding) => binding.get(&call.tool_name, &principal).map(|(_, m)| m),
            None => self
                .catalog
                .get(&call.tool_name, &principal)
                .await
                .map(|(_, m)| m),
        };
        // Only disclose a declared discriminator value. An unknown action can
        // contain arbitrary argument text and must stay inside the digest.
        let action = metadata.as_ref().and_then(|metadata| {
            let discriminator = &metadata.parameters["properties"]["action"];
            let action = call
                .params
                .get("action")
                .unwrap_or(&discriminator["default"])
                .as_str()?;
            discriminator["enum"]
                .as_array()?
                .iter()
                .any(|value| value.as_str() == Some(action))
                .then(|| action.to_owned())
        });
        let source = match metadata.as_ref().map(|metadata| &metadata.source) {
            Some(crate::tools::metadata::ToolSource::Mcp { server, .. }) => format!("mcp:{server}"),
            Some(crate::tools::metadata::ToolSource::BuiltIn) => "builtin".to_string(),
            None => "unavailable".to_string(),
        };
        let params_digest = {
            use sha2::{Digest, Sha256};
            let canonical = call.params.to_string();
            let digest = Sha256::digest(canonical.as_bytes());
            format!("sha256:{}", hex_encode(&digest))
        };
        Described {
            action,
            source,
            params_digest,
        }
    }

    /// After a call: a `Bash` call's workspace changes (the second scan),
    /// and a foreground `Agent` call's worker run, folded into the turn.
    async fn record_changes(
        log: &Arc<crate::tools::changes::ChangeLog>,
        key: &crate::tools::changes::TurnKey,
        call: &ToolCallSpec,
        before: Option<crate::tools::changes::Scan>,
        dispatched: &Result<Dispatched>,
    ) {
        if let Some(before) = before {
            let log = Arc::clone(log);
            let key = key.clone();
            let recorded = tokio::task::spawn_blocking(move || match log.scan() {
                Some(after) => log.record_scan(&key, &before, &after),
                None => Ok(()),
            })
            .await;
            if let Ok(Err(e)) = recorded {
                tracing::warn!("could not record a shell call's changes: {e:#}");
            }
        }
        if call.tool_name == "Agent" {
            let child = dispatched
                .as_ref()
                .ok()
                .filter(|d| d.json["status"] == "completed")
                .and_then(|d| d.json["run_id"].as_str());
            if let Some(child) = child {
                if let Err(e) = log.link(key, child) {
                    tracing::warn!("could not link a delegated turn: {e:#}");
                }
            }
        }
    }

    async fn execute_inner(
        &self,
        call: &ToolCallSpec,
        call_id: &str,
        late: Option<Arc<LateEnd>>,
        recorder: Option<Arc<dyn peko_tools_core::FileChangeSink>>,
    ) -> Result<Dispatched> {
        let tool_name = call.tool_name.clone();
        // An empty id is no principal: tools must see `None` (and fail
        // closed), and background work it spawns must be system-owned —
        // never owned by a principal named "".
        let caller_principal = call.principal_id.as_deref().filter(|id| !id.is_empty());
        let principal_id = caller_principal
            .map(|id| peko_subject::PrincipalId(id.to_string()))
            .unwrap_or_else(|| peko_subject::PrincipalId::system().clone());

        // 1. Resolve the tool from the catalog (presence =
        //    executability — ADR-066 D1).
        let binding = call.catalog_binding.as_ref().and_then(|binding| {
            binding
                .as_any()
                .downcast_ref::<crate::tools::catalog::CatalogBinding>()
        });
        let resolved = if let Some(binding) = binding {
            binding.get(&tool_name, &principal_id)
        } else if call.catalog_binding.is_some() {
            None
        } else {
            self.catalog.get(&tool_name, &principal_id).await
        };
        let Some((tool, metadata)) = resolved else {
            let text = format!("Tool '{tool_name}' not available");
            return Ok(Dispatched::refused(text, Outcome::Error));
        };

        // 2. F32b — validate LLM-emitted args against the tool's
        //    declared JSON Schema before any preprocessing.
        // Workflow depth is injected by the trusted IPC run-token path, and
        // a Page snapshot digest by the gate below when it files a request
        // (ADR-162), so only an approved replay may carry one. Neither is
        // part of the public schema. Validate only the public args; retain
        // the injected value for the tool.
        let builtin = metadata.source == crate::tools::metadata::ToolSource::BuiltIn;
        let injected = match tool_name.as_str() {
            crate::tools::builtin::WORKFLOW_TOOL_NAME => Some("_workflow_depth"),
            "Page"
                if call.acting_for.as_ref().is_some_and(|stamp| {
                    matches!(stamp.origin, peko_tools_core::Origin::Approval { .. })
                }) =>
            {
                Some(crate::tools::builtin::page::DIGEST_PARAM)
            }
            _ => None,
        }
        .filter(|key| builtin && call.params.get(key).is_some());
        let public_params = injected.map(|key| {
            let mut params = call.params.clone();
            if let Some(object) = params.as_object_mut() {
                object.remove(key);
            }
            params
        });
        if let Err(msg) = AsyncExecutionRouter::validate_tool_args(
            &metadata.parameters,
            public_params.as_ref().unwrap_or(&call.params),
            &tool_name,
        ) {
            warn!(tool = %tool_name, "Tool arg validation failed; returning as tool failure");
            let text = format!("Error: {msg}");
            return Ok(Dispatched::refused(text, Outcome::Error));
        }

        // 3. ADR-078 floor: a call without a stamp is unattributed and
        //    reaches nothing; an untrusted run never gets the shell or an
        //    MCP server its owner did not mark safe.
        let stamp = call
            .acting_for
            .clone()
            .unwrap_or_else(peko_tools_core::ActingFor::unattributed);
        let mcp_server = match &metadata.source {
            crate::tools::metadata::ToolSource::Mcp { server, .. } => Some(server.as_str()),
            crate::tools::metadata::ToolSource::BuiltIn => None,
        };
        // ADR-113: what the owner's `ACCESS.toml` gives this visitor.
        let principal_workspace = caller_principal.and_then(|_| self.workspace_for(&principal_id));
        let reach = self.visitor_reach(principal_workspace.as_deref(), &stamp);
        if let Some(reason) = crate::security::floor::floor_tool_refusal(&stamp, &tool_name)
            .or_else(|| {
                crate::security::floor::action_refusal(
                    &stamp,
                    &tool_name,
                    &call.params,
                    reach.as_ref().is_some_and(|reach| reach.rule.ask_owner),
                )
            })
            .or_else(|| {
                crate::security::floor::owner_task_refusal(&stamp, &tool_name, &call.params)
            })
        {
            self.emit_floor_denial(call, &stamp, &reason).await;
            let text = format!("Error: {reason}");
            return Ok(Dispatched::refused(text, Outcome::FloorDenied));
        }
        // ADR-155 D4: a turn sitting in on a conversation is not a member
        // of it. The runtime gives it three things there whatever the
        // access rules for the author say, and never a post into it.
        let sit_in = crate::principal::sit_in::allowance(
            &principal_id.0,
            call.session_id.as_deref(),
            &stamp,
            &tool_name,
            &call.params,
        );
        if sit_in == crate::principal::sit_in::Allowance::NotAMember {
            let reason = crate::principal::sit_in::NOT_A_MEMBER;
            self.emit_floor_denial(call, &stamp, reason).await;
            let text = format!("Error: {reason}");
            return Ok(Dispatched::refused(text, Outcome::FloorDenied));
        }
        let sits_in = sit_in == crate::principal::sit_in::Allowance::Allowed;
        // ADR-134 D6: the call's resources, as matrix cells name them.
        let resources = crate::security::matrix::resource_keys(
            &tool_name,
            mcp_server.map(|server| (server, tool_name.as_str())),
            &call.params,
        );
        // An owner-standing run still meets its column's denies: the
        // owner's self-denies, and what a column the owner gave their
        // clearance denies (that column never holds `Access:set`).
        if stamp.is_owner() {
            if let Some(reason) = principal_workspace
                .as_deref()
                .and_then(|ws| self.owner_column_denial(ws, &stamp, &resources))
            {
                self.emit_floor_denial(call, &stamp, &reason).await;
                let text = format!("Error: {reason}");
                return Ok(Dispatched::refused(text, Outcome::FloorDenied));
            }
        }

        // ADR-145 D5, D6: a run attached to another of the owner's
        // computers sends its file, `Bash` and `Computer` calls there.
        // Only owner runs reach another computer; the computer it uses
        // checks paths against what it lends (D8).
        let lent_to = crate::lending::service().and_then(|service| {
            service
                .route(call.run_id.as_deref(), &tool_name)
                .map(|to| (service, to))
        });
        if lent_to.is_some() && !stamp.is_owner() {
            let reason = "another computer is used only for work done for the owner";
            self.emit_floor_denial(call, &stamp, reason).await;
            let text = format!("Error: {reason}");
            return Ok(Dispatched::refused(text, Outcome::FloorDenied));
        }
        let routed = lent_to.as_ref().map(|(_, to)| to.clone());
        let tool: Arc<dyn peko_tools_core::Tool> = match &lent_to {
            Some((service, to)) => {
                let Some(peko) = (match caller_principal {
                    Some(id) => service.peko_key(id).await,
                    None => None,
                }) else {
                    let text = "Error: this peko has no key, so it cannot use another computer"
                        .to_string();
                    return Ok(Dispatched::refused(text, Outcome::Error));
                };
                let name = crate::lending::ROUTED_TOOLS
                    .iter()
                    .find(|t| **t == tool_name)
                    .copied()
                    .unwrap_or("Read");
                Arc::new(crate::lending::host::LentCall {
                    service: Arc::clone(service),
                    to: to.clone(),
                    peko,
                    run: call.run_id.clone().unwrap_or_default(),
                    tool: name,
                    stamp: stamp.clone(),
                })
            }
            None => tool,
        };

        // A principal's runs work in its own folder: without an explicit
        // workspace on the call, relative paths and the default directory
        // of the file tools and Bash are the principal workspace, not the
        // runtime-wide `<data>/workspaces` every principal used to share.
        let call_workspace: Option<String> = call
            .workspace
            .clone()
            .filter(|w| !w.is_empty())
            .or_else(|| {
                principal_workspace
                    .as_ref()
                    .map(|w| w.to_string_lossy().into_owned())
            });

        let mut params = call.params.clone();
        // Only the dispatcher limits a search (below); a model's own value
        // is dropped.
        if let Some(obj) = params.as_object_mut() {
            obj.remove(crate::tools::builtin::fs::VISITOR_SCOPE_PARAM);
        }
        if routed.is_none() {
            apply_workspace_injection(&mut params, &tool_name, call_workspace.as_deref());
        }
        let workspace = principal_workspace;
        if !stamp.is_owner() {
            // The file tools default to a runtime-wide directory; a
            // non-owner run's relative paths are its workspace's instead.
            confine_relative_paths(&mut params, &tool_name, workspace.as_deref());
        }
        // The call as the reviewer and the owner see it: an approval is
        // bound to exactly these arguments.
        let gated = crate::security::judge::GatedCall {
            principal_id: principal_id.0.clone(),
            principal_name: call.principal_name.clone(),
            session_id: call.session_id.clone(),
            agent_id: call.agent_id.clone(),
            workspace: call.workspace.clone(),
            stamp: stamp.clone(),
            tool_name: tool_name.clone(),
            params: params.clone(),
            call_id: Some(call_id.to_string()),
        };

        // ADR-113 D2: a visitor's run gets only the tools and MCP servers
        // the owner's `ACCESS.toml` lists, unless the owner approved this
        // very call.
        // A task handed to the owner passed `owner_task_refusal` above
        // and waits for the owner's own decision, whatever `ACCESS.toml`
        // lists (ADR-100 D2, ADR-120 D5).
        let owner_task = crate::security::floor::is_owner_task(&tool_name, &call.params);
        if let Some((reason, grant)) = (!owner_task && !sits_in)
            .then(|| {
                crate::security::floor::unlisted_tool(
                    &stamp,
                    &tool_name,
                    mcp_server,
                    reach.as_ref(),
                )
            })
            .flatten()
        {
            if let Some(refused) = self
                .unlisted(call, &stamp, &gated, reach.as_ref(), &reason, &grant)
                .await
            {
                return Ok(refused);
            }
        }
        // ADR-134 D4: a part's own cell (`Workflow:triage`, `Channel:invite`)
        // decides past the tool's.
        if let (false, true, Some(reach)) =
            (owner_task || sits_in, stamp.is_untrusted(), reach.as_ref())
        {
            if let Some(refused) = self
                .part_check(call, &stamp, &gated, reach, &tool_name, &resources)
                .await
            {
                return Ok(refused);
            }
        }

        // 4. Build the ToolContext once so the cancel watcher and the
        //    exec closure share the same abort receiver / identity
        //    fields.
        let mut base_ctx = peko_tools_core::ToolContext::for_hook_run(
            call.run_id.clone().unwrap_or_default(),
            call.tool_call_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            &tool_name,
        )
        .with_call_id(call_id)
        .with_agent_id(call.agent_id.clone().unwrap_or_default())
        .with_session_id(call.session_id.clone().unwrap_or_default());
        if let Some(stamp) = call.acting_for.clone() {
            base_ctx = base_ctx.with_acting_for(stamp);
        }
        // No workspace stays `None`: an empty one would be copied into a
        // background task's dispatch and injected as `cwd: ""`.
        if let Some(workspace) = call_workspace.as_deref() {
            base_ctx = base_ctx.with_workspace(workspace);
        }
        if let Some(id) = caller_principal {
            base_ctx = base_ctx.with_principal_id(id);
            if let Some(name) = call.principal_name.as_deref().filter(|n| !n.is_empty()) {
                base_ctx = base_ctx.with_principal_name(name);
            }
        }
        let principal_async = caller_principal.and_then(|_| self.principal_async(&principal_id));
        base_ctx.background = peko_tools_core::BackgroundContext {
            progress: call.background_progress.clone(),
            spawner: principal_async.as_ref().map(|bound| {
                Arc::new(crate::tools::builtin::async_control::RuntimeSpawner(
                    Arc::clone(&bound.runtime),
                )) as Arc<dyn peko_tools_core::BackgroundSpawner>
            }),
        };
        base_ctx.file_changes = recorder;
        let tool_ctx = match call.abort_signal.as_ref() {
            Some(rx) => base_ctx.with_abort_signal(rx.clone()),
            None => base_ctx,
        };

        // Cancel watcher: if the abort signal fires, invoke
        // `on_interrupt` and stash the notice — the framework always
        // emits a notice on cancel, even for tools that do not
        // implement `InterruptibleTool` (the blanket impl supplies a
        // soft default).
        let cancel_fired = Arc::new(AtomicBool::new(false));
        let notice_slot: Arc<tokio::sync::Mutex<Option<ToolInterruptNotice>>> =
            Arc::new(tokio::sync::Mutex::new(None));
        let interrupt_watch = if let Some(mut rx) = call.abort_signal.clone() {
            let cancel_fired_w = cancel_fired.clone();
            let notice_slot_w = notice_slot.clone();
            let tool_w = tool.clone();
            let tool_ctx_w = tool_ctx.clone();
            Some(tokio_util::task::AbortOnDropHandle::new(tokio::spawn(
                async move {
                    if *rx.borrow() {
                        // Already aborted before we started watching.
                    } else if rx.changed().await.is_err() || !*rx.borrow() {
                        // Sender dropped without a flip, or flipped to false
                        // — do nothing.
                        return;
                    }
                    cancel_fired_w.store(true, Ordering::SeqCst);
                    let notice = tool_w.on_interrupt("", &tool_ctx_w).await;
                    *notice_slot_w.lock().await = Some(notice);
                },
            )))
        } else {
            None
        };

        // 5. Route through the timeout/detach machinery.
        let tool_exec_ctx = ToolExecutionContext::new(
            call.agent_id
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            call.session_id
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            "hook_run".to_string(),
        )
        .with_workspace(call_workspace.clone().unwrap_or_else(|| ".".to_string()))
        .with_principal_id(caller_principal.map(str::to_string))
        .with_executor(principal_async.map(|bound| bound.executor));

        // ADR-078 path floor: confinement, the cross-principal boundary,
        // and protected files (a non-owner's write becomes a proposal).
        //
        // ADR-113 D8: a visitor's file call on a path the owner's
        // `ACCESS.toml` gives it (its own folder, `read`, `write`) is the
        // owner's standing decision, so it is not reviewed again. The
        // reviewer never sees the conversation and cannot tell why a
        // shared file is being read.
        let mut listed_file_call = false;
        let file_target = if routed.is_none() {
            crate::security::floor::file_tool_target(&tool_name, &params)
        } else {
            None
        };
        if let Some((target, write)) = file_target {
            if !stamp.is_owner()
                && tool_name == "Glob"
                && params["pattern"]
                    .as_str()
                    .is_some_and(crate::security::floor::glob_pattern_escapes)
            {
                let reason = "Glob patterns may not leave their base path while acting for \
                              someone other than the owner";
                self.emit_floor_denial(call, &stamp, reason).await;
                let text = format!("Error: {reason}");
                return Ok(Dispatched::refused(text, Outcome::FloorDenied));
            }
            // A recursive search from above the runtime's state would read
            // it file by file; the per-path check below sees only the root.
            if matches!(tool_name.as_str(), "Glob" | "Grep") {
                let data_dir = crate::common::paths::default_data_dir();
                if let Some(reason) = crate::security::floor::search_root_refusal(
                    &stamp,
                    workspace.as_deref(),
                    Some(&data_dir),
                    &target,
                ) {
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    let text = format!("Error: {reason}");
                    return Ok(Dispatched::refused(text, Outcome::FloorDenied));
                }
            }
            let mut decision = crate::security::floor::check_path(
                &stamp,
                workspace.as_deref(),
                &target,
                write,
                reach.as_ref(),
            );
            // ADR-113: a visitor's search from a folder above what it
            // reaches (the workspace itself, say) runs, but walks only its
            // own folder and the listed paths under it, instead of being
            // refused and leaving the model to guess where to look.
            if matches!(tool_name.as_str(), "Glob" | "Grep")
                && decision != crate::security::floor::PathDecision::Allow
            {
                if let (Some(reach), Some(ws)) = (reach.as_ref(), workspace.as_deref()) {
                    let scope = reach.search_scope(
                        &crate::security::floor::resolve(ws),
                        &crate::security::floor::resolve(&target),
                    );
                    if !scope.is_empty() {
                        if let Some(obj) = params.as_object_mut() {
                            obj.insert(
                                crate::tools::builtin::fs::VISITOR_SCOPE_PARAM.into(),
                                serde_json::json!(scope
                                    .iter()
                                    .map(|p| p.to_string_lossy().into_owned())
                                    .collect::<Vec<_>>()),
                            );
                        }
                        decision = crate::security::floor::PathDecision::Allow;
                    }
                }
            }
            listed_file_call =
                reach.is_some() && decision == crate::security::floor::PathDecision::Allow;
            // ADR-113 D4, D10: a path the owner's file does not list is
            // refused or put to the owner; one they approved is checked
            // again as if it were listed.
            if let crate::security::floor::PathDecision::Unlisted { reason, grant } = &decision {
                if let Some(refused) = self
                    .unlisted(call, &stamp, &gated, reach.as_ref(), reason, grant)
                    .await
                {
                    return Ok(refused);
                }
                let granted = reach.as_ref().map(|reach| reach.with_grant(grant));
                decision = crate::security::floor::check_path(
                    &stamp,
                    workspace.as_deref(),
                    &target,
                    write,
                    granted.as_ref(),
                );
            }
            let asks_owner = reach.as_ref().is_none_or(|reach| reach.rule.ask_owner);
            match decision {
                crate::security::floor::PathDecision::Unlisted { reason, .. } => {
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    let text = format!("Error: {reason}");
                    return Ok(Dispatched::refused(text, Outcome::FloorDenied));
                }
                crate::security::floor::PathDecision::Propose { relative } if !asks_owner => {
                    let reason = format!(
                        "`{relative}` is protected: only the owner writes it, and changes to \
                         it are not taken from this conversation."
                    );
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    let text = format!("Error: {reason}");
                    return Ok(Dispatched::refused(text, Outcome::FloorDenied));
                }
                crate::security::floor::PathDecision::Allow => {
                    // ADR-113 D5: a conversation's own folder is capped.
                    if let Some(reason) = write
                        .then(|| {
                            own_folder_overflow(
                                reach.as_ref(),
                                workspace.as_deref(),
                                &target,
                                &params,
                            )
                        })
                        .flatten()
                    {
                        self.emit_floor_denial(call, &stamp, &reason).await;
                        let text = format!("Error: {reason}");
                        return Ok(Dispatched::refused(text, Outcome::FloorDenied));
                    }
                }
                crate::security::floor::PathDecision::Deny(reason) => {
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    let text = format!("Error: {reason}");
                    return Ok(Dispatched::refused(text, Outcome::FloorDenied));
                }
                crate::security::floor::PathDecision::Propose { relative } => {
                    let workspace = workspace.expect("a proposal needs a workspace");
                    let filed = crate::security::proposals::file(
                        &workspace, &stamp, &relative, &tool_name, &params,
                    )
                    .await;
                    return Ok(match filed {
                        Ok(path) => {
                            let text = format!(
                                "`{relative}` is protected: only the owner writes it. Your \
                                 change was filed for the owner's review at {}; it is not \
                                 applied.",
                                path.display()
                            );
                            let json = serde_json::json!({
                                "proposed": true,
                                "target": relative,
                                "proposal": path.display().to_string(),
                                "message": text,
                            });
                            Dispatched {
                                text,
                                json,
                                success: true,
                                outcome: Outcome::Proposed,
                            }
                        }
                        Err(e) => {
                            let text = format!("Error: could not file the proposal: {e:#}");
                            Dispatched::refused(text, Outcome::Error)
                        }
                    });
                }
            }
            // ADR-080 D4: a scheduled owner run's write to hot memory that
            // adds an entry without an owner-only source is filed instead.
            if write && crate::security::memory_gate::is_screened(&stamp) {
                if let Some(workspace) = workspace.as_deref() {
                    // A role's note reaches everyone the role talks to;
                    // what a scheduled run learned about one person
                    // belongs where only they, or the owner, see it.
                    if let Some(reason) = role_note_refusal(workspace, &target) {
                        self.emit_floor_denial(call, &stamp, &reason).await;
                        let text = format!("Error: {reason}");
                        return Ok(Dispatched::refused(text, Outcome::PolicyDenied));
                    }
                    match self
                        .screen_hot_memory(
                            &principal_id,
                            workspace,
                            &target,
                            &stamp,
                            &tool_name,
                            &params,
                        )
                        .await
                    {
                        MemoryScreen::Pass => {}
                        MemoryScreen::Done(dispatched) => return Ok(dispatched),
                    }
                }
            }
        }

        // ADR-162. Even an owner turn needs a fresh decision on these bytes.
        // Only the gate can authenticate a replay of the saved call.
        if tool_name == "Page" && !matches!(params["action"].as_str(), Some("list" | "history")) {
            let Some(gate) = self.policy_gate().filter(|_| stamp.is_owner()) else {
                return Ok(Dispatched::refused(
                    "Error: Page needs owner approval".into(),
                    Outcome::FloorDenied,
                ));
            };
            if !gate.is_approved_replay(&gated).await {
                let mut pending = gated.clone();
                let reason = match crate::tools::builtin::PageTool::prepare(
                    &mut pending.params,
                    workspace.as_deref(),
                )
                .await
                {
                    Ok(reason) => reason,
                    Err(err) => {
                        return Ok(Dispatched::refused(
                            format!("Error: {err:#}"),
                            Outcome::Error,
                        ))
                    }
                };
                pending.workspace = workspace
                    .as_deref()
                    .and_then(|p| p.to_str())
                    .map(str::to_owned);
                return Ok(awaiting_owner(
                    gate.ask_owner(&pending, &reason).await,
                    "the owner must review this page change",
                ));
            }
        }

        // ADR-078 D7: a non-owner run's sensitive call goes to the
        // policy reviewer, which never sees the conversation behind it.
        let owner_decides = crate::security::judge::owner_decides(&stamp, &tool_name, &params);
        // ADR-134 D5: an explicit `allow` cell is the owner's standing
        // decision; the reviewer does not look again.
        let allowed_outright = reach.as_ref().is_some_and(|reach| {
            resources
                .iter()
                .any(|(resource, _)| reach.rule.unreviewed.iter().any(|r| r == resource))
        });
        // ADR-133 D9: a note to the peko's own owner is how a visitor's
        // request reaches the one who decides it. The owner reads it
        // marked with whom it is from; a reviewer that sees no
        // conversation has nothing to add, and refused every such note
        // the policy did not spell out.
        let note_to_owner = tool_name == "ChannelSend"
            && params.get("react").is_none_or(serde_json::Value::is_null)
            && params["to"].as_str().is_some_and(|to| {
                to.trim().eq_ignore_ascii_case("owner")
                    || crate::security::owners::owner_of(&principal_id.0).as_deref() == Some(to)
            });
        // ADR-143 D4: a turn hook's call is the owner's own code, not a
        // model's choice under someone's words: the reviewer, which judges
        // those, does not look. The floor, deny cells, the hook's `tools`
        // and the actor's budget still hold. (A reviewer that read an
        // abusive post in an intake check's prompt refused the check.)
        let hook_call = crate::principal::turn_hooks::in_hook();
        // A post in the turn's own conversation is its reply, written early
        // or in parts. Where the owner has replies reviewed, it is reviewed
        // as one, with what a reply's reviewer knows; where not, it is not
        // reviewed at all, as a final reply is not. A refusal comes back as
        // the call's result, so the turn can say it differently.
        if let (false, Some(text)) = (
            hook_call || stamp.is_owner(),
            crate::security::judge::own_conversation_post(&stamp, &tool_name, &params),
        ) {
            if let Some(gate) = self.policy_gate() {
                if let crate::security::judge::Verdict::Deny(reason) =
                    gate.review_reply(&stamp, &principal_id.0, text).await
                {
                    let reason = format!(
                        "this message was not sent. The policy reviewer withheld it: {reason}. A new message is reviewed again."
                    );
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    return Ok(Dispatched::refused(
                        format!("Error: {reason}"),
                        Outcome::PolicyDenied,
                    ));
                }
            }
        }
        if owner_decides.is_some()
            || (!listed_file_call
                && !allowed_outright
                && !note_to_owner
                && !sits_in
                && !hook_call
                && crate::security::judge::needs_review(&stamp, &tool_name, &params))
        {
            use crate::security::judge::Verdict;
            let verdict = match owner_decides {
                Some(reason) => match self.policy_gate() {
                    Some(gate) if gate.is_approved_replay(&gated).await => Verdict::Allow,
                    _ => Verdict::AskOwner(reason.to_string()),
                },
                None => self.review(&gated).await,
            };
            match verdict {
                Verdict::Allow => {}
                Verdict::Deny(reason) => {
                    let reason = format!("not allowed by the owner's policy: {reason}");
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    let text = format!("Error: {reason}");
                    return Ok(Dispatched::refused(text, Outcome::PolicyDenied));
                }
                // ADR-113 D10: a visitor whose rule sends nothing to the
                // owner is refused what the reviewer finds unclear.
                Verdict::AskOwner(reason)
                    if owner_decides.is_none()
                        && reach.as_ref().is_some_and(|reach| !reach.rule.unclear_asks) =>
                {
                    let reason = format!(
                        "the owner's policy does not clearly allow it ({reason}), and this \
                         conversation's requests are not sent to the owner."
                    );
                    self.emit_floor_denial(call, &stamp, &reason).await;
                    let text = format!("Error: {reason}");
                    return Ok(Dispatched::refused(text, Outcome::PolicyDenied));
                }
                Verdict::AskOwner(reason) => {
                    let filed = match self.policy_gate() {
                        Some(gate) => gate.ask_owner(&gated, &reason).await,
                        None => Err(anyhow::anyhow!("no policy reviewer is configured")),
                    };
                    return Ok(awaiting_owner(filed, &reason));
                }
            }
        }

        // Detached tools (including Workflow subprocesses) retain their
        // caller's binding until execution ends, without a registry cycle.
        let run_binding = self.run_binding.upgrade();
        // Kept for the cancel branch: the watcher above is dropped (and so
        // aborted) when execution ends, which can cut it off before it
        // stores the tool's notice.
        let (notice_tool, notice_ctx) = (tool.clone(), tool_ctx.clone());
        let source = metadata.source.clone();
        let late_tool_name = tool_name.clone();
        let exec = move |p| {
            let tool = tool.clone();
            let tool_ctx = tool_ctx.clone();
            async move {
                let _run_binding = run_binding;
                let _interrupt_watch = interrupt_watch;
                let result = std::panic::AssertUnwindSafe(tool.execute_with_context(p, &tool_ctx))
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Tool panicked during execution")));
                // A call detached on timeout ends here, long after the
                // dispatcher returned its receipt (ADR-079 D2).
                if let Some(late) = late {
                    late.body_finished(settle(&late_tool_name, &source, &result));
                }
                result
            }
        };
        // A background-task body already runs in the background under its
        // task's timeout and cancellation: run it inline. Routing it would
        // register a second task and impose the foreground timeout, which
        // detached the work and completed the task with a mere receipt.
        let result = if call.background_progress.is_some() {
            exec(params).await
        } else {
            self.router
                .route(&tool_name, &mut params, &tool_exec_ctx, exec)
                .await
        };

        // 6. Cancel wins over a natural completion.
        let cancelled = cancel_fired.load(Ordering::SeqCst)
            || call.abort_signal.as_ref().is_some_and(|rx| *rx.borrow());
        if cancelled {
            let stashed = notice_slot.lock().await.take();
            let notice = match stashed {
                Some(notice) => notice,
                // The tool returned before the watcher stored its notice:
                // ask the tool directly so its preserved / rolled-back
                // report still reaches the agent.
                None => notice_tool.on_interrupt("", &notice_ctx).await,
            };
            let text = notice.to_tool_result_text();
            return Ok(Dispatched {
                json: Value::String(text.clone()),
                text,
                success: true,
                outcome: Outcome::Cancelled,
            });
        }
        let (mut text, json, success) = settle(&tool_name, &metadata.source, &result);
        // ADR-145 D5: once a run used another computer, each result of
        // the tools that follow it says where it ran.
        if let Some(note) =
            crate::lending::host::result_note(call.run_id.as_deref(), &tool_name, routed.as_ref())
        {
            text = format!("{note}\n{text}");
        }
        let outcome =
            if call.background_progress.is_none() && ledger::detached_task_id(&json).is_some() {
                Outcome::Detached
            } else {
                outcome_of(success, &json)
            };
        Ok(Dispatched {
            text,
            json,
            success,
            outcome,
        })
    }

    /// ADR-080 D4, D8 and ADR-129 D4: screen a scheduled owner run's
    /// `Write` / `Edit` of `kb/MEMORY.md`, `kb/CONVENTIONS.md`, or a memory
    /// file under `kb/memory/` (one entry, sourced by its frontmatter).
    /// The entries the write adds
    /// to the file must cite only owner-only sources and, under ADR-085,
    /// be found supported by them. When any entry is held, the whole call
    /// is filed for the owner and nothing of it is written: a write that
    /// rewrites an entry also removes its old version, and applying the
    /// rest would lose the entry.
    async fn screen_hot_memory(
        &self,
        principal_id: &peko_subject::PrincipalId,
        workspace: &std::path::Path,
        target: &std::path::Path,
        stamp: &peko_tools_core::ActingFor,
        tool_name: &str,
        params: &Value,
    ) -> MemoryScreen {
        use crate::security::memory_gate::{self, SourceClass, HOT_CONVENTIONS};
        let workspace = crate::security::floor::resolve(workspace);
        let target = crate::security::floor::resolve(target);
        let Some(hot) = crate::security::floor::protected_relative(&workspace, &target)
            .filter(|relative| memory_gate::is_sourced(relative))
        else {
            return MemoryScreen::Pass;
        };
        let hot = hot.as_str();
        let memory_file = memory_gate::is_memory_file(hot);
        let existing = tokio::fs::read_to_string(&target).await.unwrap_or_default();
        // The file as the call would leave it, so an entry is judged
        // whole even when an edit touches one of its lines. An edit the
        // tool will refuse is screened on its replacement text alone.
        let candidate = match tool_name {
            "Write" => params["content"].as_str().map(str::to_string),
            "Edit" => params["new_string"].as_str().map(|new| {
                memory_gate::apply_edit(
                    &existing,
                    params["old_string"].as_str().unwrap_or_default(),
                    new,
                    params["replace_all"].as_bool().unwrap_or(false),
                )
                .unwrap_or_else(|| new.to_string())
            }),
            _ => None,
        };
        let Some(candidate) = candidate else {
            return MemoryScreen::Pass;
        };
        // A memory file is one entry: what it says, sourced by its
        // frontmatter (ADR-129 D4).
        let (existing, candidate) = if memory_file {
            (
                memory_gate::memory_file_entry(hot, &existing),
                memory_gate::memory_file_entry(hot, &candidate),
            )
        } else {
            (existing, candidate)
        };
        // ADR-136 D1: a scheduled run only adds to `kb/MEMORY.md`; the
        // tidy-up after the nightly pass takes entries out.
        if hot == memory_gate::HOT_MEMORY {
            let gone = memory_gate::removed(&existing, &candidate);
            if !gone.is_empty() {
                let mut listed = String::new();
                for entry in gone.iter().take(12) {
                    listed.push_str(&format!("\n- {}", memory_gate::flatten(entry)));
                }
                let text = format!(
                    "Nothing was written: this {tool_name} removes or rewrites entries already in \
                     `{hot}`. A scheduled turn only adds there: when a fact changed, add the whole \
                     fact as it now stands, with its source and every detail of the old entry that \
                     still holds, and leave the old entry. The tidy-up after the memory pass takes \
                     out what is superseded. Entries this {tool_name} would remove or change:{listed}"
                );
                return MemoryScreen::Done(Dispatched::refused(text, Outcome::PolicyDenied));
            }
            // ADR-136 D5: what a tidy-up took out lately stays out.
            let archive = read_archive(&workspace).await;
            let today = chrono::Utc::now().date_naive();
            let back = memory_gate::readded(
                &memory_gate::added_entries(&existing, &candidate),
                &archive,
                today,
            );
            if !back.is_empty() {
                let mut listed = String::new();
                for (entry, line) in &back {
                    listed.push_str(&format!(
                        "\n- {} — taken out on {} ({})",
                        memory_gate::flatten(entry),
                        line.date,
                        line.how
                    ));
                }
                let text = format!(
                    "Nothing was written: this {tool_name} puts back entries the tidy-up took out of \
                     `{hot}` in the last {} days (`{}/` says why). Add one again only when something \
                     newer than that says it holds, citing it; otherwise repeat the change without \
                     them:{listed}",
                    memory_gate::READD_GUARD_DAYS,
                    memory_gate::ARCHIVE_DIR
                );
                return MemoryScreen::Done(Dispatched::refused(text, Outcome::PolicyDenied));
            }
        }
        let gate = self.policy_gate();
        let mut classes = std::collections::HashMap::new();
        for source in memory_gate::cited(&existing, &candidate) {
            let class = match &gate {
                Some(gate) => gate.source_class(&principal_id.0, &source).await,
                None => SourceClass::Unknown,
            };
            classes.insert(source, class);
        }
        let mut held = memory_gate::screen(&existing, &candidate, &classes);
        // ADR-085: when every added entry passes the source check, the
        // entries go to a reviewer with excerpts of what they cite;
        // unsupported or unchecked ones are held too. A write already
        // held needs no review.
        if held.is_empty() {
            let claims = memory_gate::claims(&existing, &candidate);
            if !claims.is_empty() {
                let checks = match &gate {
                    Some(gate) => gate.check_claims(&principal_id.0, &claims).await,
                    None => claims
                        .iter()
                        .map(|_| {
                            memory_gate::ClaimCheck::Unchecked("no reviewer is configured".into())
                        })
                        .collect(),
                };
                held = memory_gate::hold_unsupported(&claims, &checks);
            }
        }
        if held.is_empty() {
            return MemoryScreen::Pass;
        }
        let filed = match crate::security::proposals::file_held(&workspace, stamp, hot, &held).await
        {
            Ok(paths) => paths,
            Err(e) => {
                let text = format!("Error: could not file the held-back entries: {e:#}");
                return MemoryScreen::Done(Dispatched::refused(text, Outcome::Error));
            }
        };
        let mut reasons = String::new();
        for h in &held {
            reasons.push_str(&format!(
                "\n- {} — {}",
                memory_gate::flatten(&h.entry),
                h.describe()
            ));
        }
        let elsewhere = if hot == HOT_CONVENTIONS {
            "Keep lessons from conversations with others in `kb/dreams/` instead."
        } else {
            "Keep facts about other people in their conversation's `NOTES.md` or in \
             `kb/people/` notes instead."
        };
        let cite = if memory_file {
            "its frontmatter `source:` names"
        } else {
            "the entry cites `(source: …)` naming"
        };
        let repeat = if memory_file {
            "A memory file is one entry, held or written whole: write it again only with \
             what its sources say."
        } else {
            "To apply the rest, repeat the change without these entries, leaving any \
             existing entry they would replace as it is."
        };
        let note = format!(
            "Nothing was written to `{hot}`: {} entr{} in this {tool_name} could not be added, \
             so the whole {tool_name} was filed for the owner ({}) and the file is unchanged. \
             A scheduled run adds an entry there only when {cite} \
             sessions or channels that only the owner speaks in and, while others are \
             talking to this principal, a reviewer finds it supported by them. {repeat} \
             {elsewhere}{reasons}",
            held.len(),
            if held.len() == 1 { "y" } else { "ies" },
            filed
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let json = serde_json::json!({
            "proposed": true,
            "target": hot,
            "proposals": filed.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            "message": note,
        });
        MemoryScreen::Done(Dispatched {
            text: note,
            json,
            success: true,
            outcome: Outcome::Proposed,
        })
    }

    /// The audit sink, for events the runtime raises outside a call.
    pub(crate) fn audit(&self) -> Option<&Arc<peko_observability::Observability>> {
        self.audit.as_ref()
    }

    /// Emit a `Security` audit event for a call the ADR-078 floor refused.
    async fn emit_floor_denial(
        &self,
        call: &ToolCallSpec,
        stamp: &peko_tools_core::ActingFor,
        reason: &str,
    ) {
        tracing::info!(tool = %call.tool_name, actor = %stamp.actor, "trust floor refused a call: {reason}");
        let Some(audit) = self.audit.as_ref() else {
            return;
        };
        let caller = stamp.actor.parse::<peko_subject::ActorRef>().ok();
        let result = audit
            .audit_security_with_caller(
                caller.as_ref(),
                "tool.floor_denied",
                call.agent_id.as_deref(),
                serde_json::json!({
                    "tool_name": call.tool_name,
                    "principal_id": call.principal_id,
                    "session_id": call.session_id,
                    "acting_for": stamp,
                    "reason": reason,
                }),
            )
            .await;
        if let Err(e) = result {
            debug!("failed to emit tool.floor_denied audit event: {e}");
        }
    }

    /// Emit the `tool.call` audit event (Info severity): tool name,
    /// declared action, the call's ids, principal, session, caller, a
    /// digest of the params (never the params themselves — those go to
    /// the principal's ledger), outcome, success, and duration.
    async fn emit_audit(
        &self,
        call: &ToolCallSpec,
        call_id: &str,
        described: &Described,
        outcome: Outcome,
        success: bool,
        elapsed: std::time::Duration,
    ) {
        let Some(audit) = self.audit.as_ref() else {
            return;
        };
        // ADR-078: the stamp's actor is the attributed caller. A group
        // stamp names a channel, not an actor, and attributes to nobody.
        let caller = call
            .acting_for
            .as_ref()
            .and_then(|stamp| stamp.actor.parse::<peko_subject::ActorRef>().ok());
        let result = audit
            .audit_with_caller(
                caller.as_ref(),
                "tool.call",
                call.agent_id.as_deref(),
                serde_json::json!({
                    "call_id": call_id,
                    "run_id": call.run_id,
                    "tool_call_id": call.tool_call_id,
                    "parent": call.parent,
                    "tool_name": call.tool_name,
                    "action": described.action,
                    "agent_id": call.agent_id,
                    "principal_id": call.principal_id,
                    "principal_name": call.principal_name,
                    "session_id": call.session_id,
                    "acting_for": call.acting_for,
                    "params_digest": described.params_digest,
                    "outcome": outcome.as_str(),
                    "success": success,
                    "duration_ms": elapsed.as_millis() as u64,
                }),
            )
            .await;
        if let Err(e) = result {
            warn!("failed to emit tool.call audit event: {e:#}");
        }
    }

    /// Emit a `Security` audit event for a ledger write that failed
    /// (ADR-079 D5).
    async fn emit_ledger_failure(&self, call: &ToolCallSpec, call_id: &str, error: &anyhow::Error) {
        warn!(tool = %call.tool_name, "tool ledger write failed: {error:#}");
        let Some(audit) = self.audit.as_ref() else {
            return;
        };
        let result = audit
            .audit_security(
                ledger::EVENT_WRITE_FAILED,
                call.agent_id.as_deref(),
                serde_json::json!({
                    "call_id": call_id,
                    "tool_name": call.tool_name,
                    "principal_id": call.principal_id,
                    "session_id": call.session_id,
                    "acting_for": call.acting_for,
                    "error": format!("{error:#}"),
                }),
            )
            .await;
        if let Err(e) = result {
            warn!(
                "failed to emit {} audit event: {e:#}",
                ledger::EVENT_WRITE_FAILED
            );
        }
    }
}

/// What [`ToolDispatcher::execute_inner`] settled on.
impl ToolDispatcher {
    /// ADR-143 D12: when an owner run's write changed a hook, add what
    /// loaded (or that it waits for Confirm) to the call's result.
    async fn report_hook_write(call: &ToolCallSpec, done: &mut Dispatched) {
        let Some(stamp) = call.acting_for.as_ref().filter(|s| s.is_owner()) else {
            return;
        };
        let (Some(workspace), Some(path)) =
            (call.workspace.as_deref(), call.params["file_path"].as_str())
        else {
            return;
        };
        let workspace = std::path::Path::new(workspace);
        let path = std::path::Path::new(path);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace.join(path)
        };
        let Some(report) = crate::principal::turn_hooks::written(
            workspace,
            &full,
            stamp,
            call.principal_id.as_deref(),
            call.session_id.as_deref(),
        )
        .await
        else {
            return;
        };
        done.text
            .push_str(&format!("\n\nHooks this write changed: {report}"));
        if let Some(object) = done.json.as_object_mut() {
            object.insert("hooks".into(), report);
        }
    }
}

struct Dispatched {
    text: String,
    json: Value,
    success: bool,
    outcome: Outcome,
}

impl Dispatched {
    /// A refusal: the agent sees `text` as a failure.
    fn refused(text: String, outcome: Outcome) -> Self {
        Self {
            json: Value::String(text.clone()),
            text,
            success: false,
            outcome,
        }
    }
}

/// Every entry in `kb/archive/`, newest files last (ADR-136 D4).
async fn read_archive(workspace: &std::path::Path) -> Vec<crate::security::memory_gate::Archived> {
    let dir = workspace.join(crate::security::memory_gate::ARCHIVE_DIR);
    let mut names = Vec::new();
    if let Ok(mut read) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(entry)) = read.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".md") {
                names.push(name);
            }
        }
    }
    names.sort();
    let mut out = Vec::new();
    for name in names {
        if let Ok(text) = tokio::fs::read_to_string(dir.join(&name)).await {
            out.extend(crate::security::memory_gate::parse_archive(&text));
        }
    }
    out
}

/// What both logs say about a call before it runs.
struct Described {
    action: Option<String>,
    source: String,
    params_digest: String,
}

/// The agent-facing `(text, json, success)` for a tool's raw result.
fn settle(
    tool_name: &str,
    source: &crate::tools::metadata::ToolSource,
    result: &Result<Value>,
) -> (String, Value, bool) {
    match result {
        Ok(value) => {
            let text = match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            // Agent admission refusals retain their structured envelope,
            // but are failures for audit, async dispatch and cron history.
            let success = !(tool_name == "Agent"
                && value["error_type"] == "ConcurrentLimitExceeded")
                && !(matches!(source, crate::tools::metadata::ToolSource::Mcp { .. })
                    && value["isError"] == true);
            (text, value.clone(), success)
        }
        Err(e) => {
            // `{:#}` keeps the cause chain: a `.context()` label
            // alone ("Failed to read file") hides the reason.
            let text = format!("Error: {e:#}");
            (text.clone(), Value::String(text), false)
        }
    }
}

/// The ledger outcome of a settled call. A tool that reports its own
/// failure (`"success": false`, e.g. a non-zero Bash exit) is an error
/// in the ledger even though the call itself succeeded.
fn outcome_of(success: bool, json: &Value) -> Outcome {
    if success && json.get("success") != Some(&Value::Bool(false)) {
        Outcome::Ok
    } else {
        Outcome::Error
    }
}

/// The late `end` of a call that may detach on the router's timeout
/// (ADR-079 D2). The dispatcher writes the `detached` end first, then
/// calls [`Self::detached`]; the body calls [`Self::body_finished`].
/// Whichever comes second writes the late end, so it always follows the
/// detached one.
struct LateEnd {
    ledger: Arc<Ledger>,
    redactor: Arc<Redactor>,
    call_id: String,
    started: Instant,
    state: std::sync::Mutex<LateState>,
}

enum LateState {
    Running,
    Detached,
    Finished((String, Value, bool), u64),
    Done,
}

impl LateEnd {
    fn new(ledger: Arc<Ledger>, redactor: Arc<Redactor>, call_id: String) -> Self {
        Self {
            ledger,
            redactor,
            call_id,
            started: Instant::now(),
            state: std::sync::Mutex::new(LateState::Running),
        }
    }

    fn record(
        &self,
        settled: &(String, Value, bool),
        duration_ms: u64,
    ) -> serde_json::Map<String, Value> {
        let (text, json, success) = settled;
        ledger::end_record(
            &self.call_id,
            &ledger::End {
                outcome: outcome_of(*success, json),
                duration_ms: Some(duration_ms),
                exit_code: ledger::exit_code(json),
                task_id: None,
                result: Some(ledger::excerpt(text, json, &self.redactor)),
                late: true,
            },
        )
    }

    fn body_finished(&self, settled: (String, Value, bool)) {
        let duration_ms = self.started.elapsed().as_millis() as u64;
        let mut state = self.state.lock().expect("late end poisoned");
        if matches!(*state, LateState::Detached) {
            *state = LateState::Done;
            drop(state);
            let record = self.record(&settled, duration_ms);
            let ledger = Arc::clone(&self.ledger);
            tokio::spawn(async move {
                if let Err(e) = ledger.append(record).await {
                    warn!("tool ledger write failed for a detached call: {e:#}");
                }
            });
        } else {
            *state = LateState::Finished(settled, duration_ms);
        }
    }

    async fn detached(&self, _task_id: String) {
        let finished = {
            let mut state = self.state.lock().expect("late end poisoned");
            match std::mem::replace(&mut *state, LateState::Detached) {
                LateState::Finished(settled, duration_ms) => {
                    *state = LateState::Done;
                    Some((settled, duration_ms))
                }
                _ => None,
            }
        };
        if let Some((settled, duration_ms)) = finished {
            if let Err(e) = self.ledger.append(self.record(&settled, duration_ms)).await {
                warn!("tool ledger write failed for a detached call: {e:#}");
            }
        }
    }
}

/// Hex-encode bytes (lowercase, no separators).
fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            write!(out, "{b:02x}").expect("writing to String cannot fail");
            out
        })
}

/// Anchor an untrusted run's file-tool paths at its principal's
/// workspace (ADR-078 D6): relative paths join it, and a `Glob`/`Grep`
/// without a `path` searches it. With no bound workspace, nothing changes
/// and the floor denies the call.
fn confine_relative_paths(
    params: &mut Value,
    tool_name: &str,
    workspace: Option<&std::path::Path>,
) {
    let (Some(obj), Some(workspace)) = (params.as_object_mut(), workspace) else {
        return;
    };
    let key = match tool_name {
        "Read" | "Write" | "Edit" => "file_path",
        "Glob" | "Grep" => "path",
        _ => return,
    };
    let anchored = match obj.get(key).and_then(Value::as_str) {
        Some(raw) => {
            let path = crate::tools::builtin::paths::expand_tilde(raw);
            if path.is_absolute() {
                return;
            }
            workspace.join(path)
        }
        None if key == "path" => workspace.to_path_buf(),
        None => return,
    };
    obj.insert(
        key.to_string(),
        Value::String(anchored.to_string_lossy().into_owned()),
    );
}

/// What a run is told when its call waits for the owner (`filed` is the
/// request's id), or when asking failed.
fn awaiting_owner(filed: anyhow::Result<String>, reason: &str) -> Dispatched {
    let (text, json, outcome) = match filed {
        Ok(id) => {
            // The owner sees the request on their computer; a group
            // already sees a board item's state. A post that only repeats
            // either is noise (2026-11-09 field test).
            let text = format!(
                "Waiting for the owner's approval ({id}): {reason}. Nothing was done yet. The \
                 owner is shown this request on their computer. If they approve, the result \
                 arrives in this conversation as a completed task. Unless your owner or your \
                 role says otherwise, post nothing that only repeats this: mark a board item \
                 that covers the work blocked on this approval, or say in one line that it \
                 waits for the owner."
            );
            let json = serde_json::json!({
                "pending_approval": id,
                "reason": reason,
                "message": text,
            });
            (text, json, Outcome::AwaitingOwner)
        }
        Err(e) => {
            let text = format!("Error: the owner must approve this, but asking failed: {e:#}");
            (text.clone(), Value::String(text), Outcome::Error)
        }
    };
    Dispatched {
        text,
        json,
        success: false,
        outcome,
    }
}

/// Why a scheduled owner run may not write `target`, when it is a role's
/// note (`kb/roles/`). Such a run may have read anyone's conversation, and
/// a role's note is shown in every turn of that role, whoever it serves.
fn role_note_refusal(workspace: &std::path::Path, target: &std::path::Path) -> Option<String> {
    let workspace = crate::security::floor::resolve(workspace);
    let target = crate::security::floor::resolve(target);
    let relative = target.strip_prefix(&workspace).ok()?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    crate::security::memory_gate::is_role_note(&relative).then(|| {
        format!(
            "`{relative}` was not written: a scheduled turn does not write role notes, since \
             every turn of that role is shown its note, whoever that turn is for. Keep what \
             you learned about one person in their conversation's `NOTES.md` (its folder is \
             `ACCESS.toml` `own`, `contacts/<channel id>/` by default), which only that \
             conversation sees, or in `kb/people/`, which visitors are not shown. A change \
             to how a role works is your owner's to make: file it in `kb/inbox/`."
        )
    })
}

/// Why a write to `target` would overfill the conversation's own folder
/// (ADR-113 D5), if it would. Counts what the call adds: a `Write`'s
/// content or an `Edit`'s replacement.
fn own_folder_overflow(
    reach: Option<&crate::security::access::Reach>,
    workspace: Option<&std::path::Path>,
    target: &std::path::Path,
    params: &Value,
) -> Option<String> {
    let (reach, workspace) = (reach?, workspace?);
    let workspace = crate::security::floor::resolve(workspace);
    let own = crate::security::access::own_path(&workspace, reach)?;
    if !crate::security::floor::resolve(target).starts_with(&own) {
        return None;
    }
    let adding = ["content", "new_string"]
        .iter()
        .filter_map(|key| params.get(*key).and_then(Value::as_str))
        .map(|text| text.len() as u64)
        .sum::<u64>();
    let held = crate::security::access::dir_size(&own);
    let cap = reach.rule.own_max_bytes;
    (held.saturating_add(adding) > cap).then(|| {
        format!(
            "this conversation's folder holds {held} bytes and may hold {cap}; this write \
             adds {adding}. It fits once something there is shortened or removed."
        )
    })
}

/// Inject the caller's workspace into filesystem-tool params.
fn apply_workspace_injection(params: &mut Value, tool_name: &str, workspace: Option<&str>) {
    let Some(obj) = params.as_object_mut() else {
        return;
    };
    // Inject agent workspace into tool parameters for filesystem tools.
    if let Some(ws) = workspace.filter(|w| !w.is_empty()) {
        match tool_name {
            "Glob" => {
                if !obj.contains_key("path") {
                    obj.insert("path".to_string(), Value::String(ws.to_string()));
                }
            }
            "Grep" => {
                if !obj.contains_key("path") {
                    obj.insert("path".to_string(), Value::String(ws.to_string()));
                }
            }
            "Bash" => {
                if !obj.contains_key("cwd") {
                    obj.insert("cwd".to_string(), Value::String(ws.to_string()));
                }
            }
            "Write" | "Edit" | "Read" => {
                if let Some(path_str) = obj.get("file_path").and_then(|v| v.as_str()) {
                    // `~/…` is the home directory, not a folder named `~`.
                    let expanded = crate::tools::builtin::paths::expand_tilde(path_str);
                    let resolved = if expanded.is_absolute() {
                        expanded
                    } else {
                        std::path::PathBuf::from(ws).join(path_str)
                    };
                    obj.insert(
                        "file_path".to_string(),
                        Value::String(resolved.to_string_lossy().to_string()),
                    );
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::metadata::ToolSource;
    use peko_tools_core::{Tool, ToolContext};

    struct ProbeTool;
    #[async_trait::async_trait]
    impl Tool for ProbeTool {
        fn name(&self) -> &str {
            "Read"
        }
        fn description(&self) -> String {
            "dispatcher probe".into()
        }
        fn parameters(&self) -> Value {
            serde_json::json!({"type":"object","properties":{"file_path":{"type":"string"},"panic":{"type":"boolean"},"action":{"type":"string","enum":["read"],"default":"read"}},"required":["file_path"]})
        }
        async fn execute(&self, _: Value) -> Result<Value> {
            unreachable!("context required")
        }
        async fn execute_with_context(&self, params: Value, ctx: &ToolContext) -> Result<Value> {
            assert_eq!(ctx.agent_id.as_deref(), Some("did:agent"));
            assert_eq!(ctx.session_id.as_deref(), Some("session"));
            assert_eq!(ctx.principal_id.as_deref(), Some("principal"));
            assert!(params["panic"] != true, "fixture panic");
            Ok(params)
        }
    }

    /// A call without a workspace injects nothing: an empty one used to
    /// reach background task bodies as `cwd: ""` and fail every spawn.
    #[test]
    fn empty_workspace_is_not_injected() {
        for tool in ["Bash", "Glob", "Grep"] {
            let mut params = serde_json::json!({});
            apply_workspace_injection(&mut params, tool, Some(""));
            assert_eq!(params, serde_json::json!({}), "{tool}");
            apply_workspace_injection(&mut params, tool, Some("/ws"));
            let key = if tool == "Bash" { "cwd" } else { "path" };
            assert_eq!(params[key], "/ws", "{tool}");
        }
    }

    /// A tool error reaches the model with its cause, not just the
    /// outermost `.context()` label.
    #[tokio::test]
    async fn tool_errors_keep_their_cause_chain() {
        use anyhow::Context as _;
        struct Failing;
        #[async_trait::async_trait]
        impl Tool for Failing {
            fn name(&self) -> &str {
                "Failing"
            }
            fn description(&self) -> String {
                "fails".into()
            }
            fn parameters(&self) -> Value {
                serde_json::json!({"type": "object"})
            }
            async fn execute(&self, _: Value) -> Result<Value> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no such file",
                ))
                .context("Failed to read notes.md")
            }
        }
        let catalog = Arc::new(ToolCatalog::new());
        catalog
            .register_system(Arc::new(Failing), ToolSource::BuiltIn)
            .await;
        let dispatcher = ToolDispatcher::new(catalog, Arc::new(AsyncExecutionRouter::new()), None);
        let mut call = ToolCallSpec::new("Failing", serde_json::json!({}));
        call.acting_for = Some(peko_tools_core::ActingFor::runtime());
        call.principal_id = Some("principal".into());
        let (text, _, success) = dispatcher.execute(call).await.unwrap();
        assert!(!success);
        assert_eq!(text, "Error: Failed to read notes.md: no such file");
    }

    /// A principal's run works in its own folder: with no workspace on the
    /// call, a relative path resolves under the principal workspace, not a
    /// runtime-wide directory (a peko's `Glob roles/*.md` found nothing).
    #[tokio::test]
    async fn relative_paths_resolve_in_the_principal_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("pekos").join("juno");
        let catalog = Arc::new(ToolCatalog::new());
        catalog
            .register_system(Arc::new(ProbeTool), ToolSource::BuiltIn)
            .await;
        let dispatcher = ToolDispatcher::new(catalog, Arc::new(AsyncExecutionRouter::new()), None);
        dispatcher.bind_workspace(
            peko_subject::PrincipalId("principal".into()),
            workspace.clone(),
        );
        let mut call = ToolCallSpec::new("Read", serde_json::json!({"file_path": "roles/root.md"}));
        call.agent_id = Some("did:agent".into());
        call.session_id = Some("session".into());
        call.principal_id = Some("principal".into());
        call.acting_for = Some(peko_tools_core::ActingFor::runtime());
        let (_, result, success) = dispatcher.execute(call).await.unwrap();
        assert!(success);
        assert_eq!(
            result["file_path"],
            workspace.join("roles/root.md").to_string_lossy().as_ref()
        );
    }

    #[tokio::test]
    async fn attributed_dispatch_audits_success_validation_unknown_and_panic_once() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let audit = Arc::new(
            peko_observability::Observability::with_audit_dir("test", dir.path().to_path_buf())
                .unwrap(),
        );
        let catalog = Arc::new(ToolCatalog::new());
        catalog
            .register_system(Arc::new(ProbeTool), ToolSource::BuiltIn)
            .await;
        let dispatcher = ToolDispatcher::new(
            catalog,
            Arc::new(AsyncExecutionRouter::new()),
            Some(Arc::clone(&audit)),
        );
        for (name, params, expected) in [
            ("Read", serde_json::json!({"file_path":"secret"}), true),
            ("Read", serde_json::json!({}), false),
            ("Unknown", serde_json::json!({}), false),
            (
                "Read",
                serde_json::json!({"file_path":"secret","panic":true}),
                false,
            ),
        ] {
            let mut call = ToolCallSpec::new(name, params);
            call.agent_id = Some("did:agent".into());
            call.session_id = Some("session".into());
            call.principal_id = Some("principal".into());
            call.acting_for = Some(peko_tools_core::ActingFor {
                actor: "user:hub:alice".into(),
                ..peko_tools_core::ActingFor::runtime()
            });
            call.workspace = Some(workspace.to_string_lossy().into_owned());
            let (_, result, success) = dispatcher.execute(call).await.unwrap();
            assert_eq!(success, expected);
            if success {
                assert_eq!(
                    result["file_path"],
                    workspace.join("secret").to_string_lossy().as_ref()
                );
            }
        }
        let events = audit.get_audit_log(10).await;
        assert_eq!(events.len(), 4);
        for event in &events {
            assert_eq!(event.event_type, "tool.call");
            if event.details["tool_name"] == "Read" {
                assert_eq!(event.details["action"], "read", "declared default action");
            } else {
                assert!(event.details["action"].is_null());
            }
            assert_eq!(event.agent_did.as_deref(), Some("did:agent"));
            assert_eq!(event.details["principal_id"], "principal");
            assert_eq!(event.details["session_id"], "session");
            assert_eq!(event.details["acting_for"]["actor"], "user:hub:alice");
            assert!(!event.details.to_string().contains("secret"));
            assert_eq!(event.details["params_digest"].as_str().unwrap().len(), 71);
        }
        let contents: String = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
            .collect();
        assert_eq!(
            contents.lines().count(),
            4,
            "each dispatch is durably audited once"
        );
    }

    /// Waits for the abort signal (or `ms`), then reports which happened.
    /// Its interrupt notice records a preserved and a rolled-back effect.
    struct Interruptible {
        ignore_abort: bool,
        ms: u64,
    }
    #[async_trait::async_trait]
    impl Tool for Interruptible {
        fn name(&self) -> &str {
            "Interruptible"
        }
        fn description(&self) -> String {
            "cancel probe".into()
        }
        async fn execute(&self, _: Value) -> Result<Value> {
            unreachable!("context required")
        }
        async fn execute_with_context(&self, _: Value, ctx: &ToolContext) -> Result<Value> {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(self.ms);
            while std::time::Instant::now() < deadline {
                if !self.ignore_abort && ctx.is_aborted() {
                    return Ok(serde_json::json!("observed abort"));
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Ok(serde_json::json!("finished"))
        }
        async fn on_interrupt(&self, id: &str, ctx: &ToolContext) -> ToolInterruptNotice {
            let mut notice = ToolInterruptNotice::soft_default(id, ctx.tool_name.as_str());
            notice.preserved = vec!["wrote a.txt".into()];
            notice.rolled_back = vec!["temp files".into()];
            notice
        }
    }

    async fn dispatch_with_abort(
        tool: Interruptible,
        abort_after: Option<std::time::Duration>,
    ) -> (
        (String, Value, bool),
        Vec<peko_observability::AuditEvent>,
        std::time::Duration,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let audit = Arc::new(
            peko_observability::Observability::with_audit_dir("test", dir.path().to_path_buf())
                .unwrap(),
        );
        let catalog = Arc::new(ToolCatalog::new());
        catalog
            .register_system(Arc::new(tool), ToolSource::BuiltIn)
            .await;
        let dispatcher = ToolDispatcher::new(
            catalog,
            Arc::new(AsyncExecutionRouter::new()),
            Some(Arc::clone(&audit)),
        );
        let (tx, rx) = tokio::sync::watch::channel(abort_after == Some(Default::default()));
        let mut call = ToolCallSpec::new("Interruptible", serde_json::json!({}));
        call.acting_for = Some(peko_tools_core::ActingFor::runtime());
        call.principal_id = Some("principal".into());
        call.abort_signal = Some(rx);
        if let Some(delay) = abort_after.filter(|d| !d.is_zero()) {
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = tx.send(true);
            });
        } else {
            std::mem::forget(tx);
        }
        let start = std::time::Instant::now();
        let result = dispatcher.execute(call).await.unwrap();
        let elapsed = start.elapsed();
        (result, audit.get_audit_log(10).await, elapsed)
    }

    /// An abort mid-call returns the tool's own interrupt notice — what was
    /// preserved and rolled back — as a successful result, audited once.
    #[tokio::test]
    async fn abort_mid_call_returns_the_tools_interrupt_notice() {
        let tool = Interruptible {
            ignore_abort: false,
            ms: 10_000,
        };
        let ((text, value, success), events, elapsed) =
            dispatch_with_abort(tool, Some(std::time::Duration::from_millis(100))).await;
        assert!(success, "a cancelled call is not a tool failure: {text}");
        assert!(
            text.starts_with("[Interruptible call was CANCELLED]"),
            "{text}"
        );
        assert!(text.contains("Preserved: wrote a.txt"), "{text}");
        assert!(text.contains("temp files"), "{text}");
        assert_eq!(value, Value::String(text.clone()));
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
        assert_eq!(events.len(), 1, "audited once");
        assert_eq!(events[0].details["tool_name"], "Interruptible");
    }

    /// Cancel wins: a tool that ignores the signal and completes still
    /// yields the interrupt notice, not its natural result.
    #[tokio::test]
    async fn cancel_wins_over_a_natural_completion() {
        let tool = Interruptible {
            ignore_abort: true,
            ms: 300,
        };
        let ((text, _, success), _, _) =
            dispatch_with_abort(tool, Some(std::time::Duration::from_millis(50))).await;
        assert!(success);
        assert!(text.contains("CANCELLED"), "{text}");
        assert!(!text.contains("finished"), "{text}");
    }

    /// A call aborted before it starts is reported as cancelled.
    #[tokio::test]
    async fn abort_before_the_call_starts_is_reported_as_cancelled() {
        let tool = Interruptible {
            ignore_abort: false,
            ms: 10_000,
        };
        let ((text, _, success), _, elapsed) =
            dispatch_with_abort(tool, Some(std::time::Duration::ZERO)).await;
        assert!(success);
        assert!(text.contains("CANCELLED"), "{text}");
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
    }

    /// Without an abort the tool's result passes through untouched.
    #[tokio::test]
    async fn no_abort_returns_the_tools_result() {
        let tool = Interruptible {
            ignore_abort: false,
            ms: 20,
        };
        let ((text, value, success), _, _) = dispatch_with_abort(tool, None).await;
        assert!(success);
        assert_eq!(value, serde_json::json!("finished"), "{text}");
    }
}
