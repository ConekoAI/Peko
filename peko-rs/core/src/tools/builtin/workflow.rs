//! `Workflow` builtin (ADR-061 D1/D6/D7, phase 2b) — runs an
//! agent-authored Python file from `<workspace>/workflows/` as an OS
//! subprocess with the caller's identity injected into its environment.
//!
//! A workflow is *procedural memory*: loops, conditionals, and polling
//! the principal wrote once and can re-run (manually, or via
//! `Cron action create` → `SpawnTool` → `Workflow`) instead of re-deriving the
//! procedure in-context every turn. Everything the workflow does that
//! matters re-enters the daemon as an attributed `ExecuteTool` call —
//! the runner itself performs no privileged effects.
//!
//! ## Spawn-time env injection (D6)
//!
//! The child gets a **minimal** environment (never the daemon's full
//! env — provider keys and other secrets must not leak into workflows):
//! `PATH`/`HOME` (+ platform bits) for interpreter usability, plus the
//! PEKO identity set:
//!
//! | Var | Value |
//! |---|---|
//! | `PEKO_DAEMON_SOCK` | daemon's unix socket (`ipc::default_socket_path()`) |
//! | `PEKO_WORKSPACE` | the calling principal's workspace path |
//! | `PEKO_PRINCIPAL_ID` | the calling principal's stable id |
//! | `PEKO_SESSION_KEY` | the calling session's attribution key (below) |
//! | `PEKO_RUN_TOKEN` | freshly minted run token (TTL = timeout + 60s) |
//! | `PEKO_WORKFLOW_DEPTH` | nesting depth of the spawned process |
//! | `PEKO_ACTING_FOR` | whom the run is for (`visitor:local:<id>`, …) |
//! | `PEKO_ACTING_FOR_TRUST` | that actor's standing (`owner`, `untrusted`) |
//!
//! The last two come from the run's stamp, never from the model's
//! arguments: a script that serves one person keys on them.
//!
//! `PEKO_SESSION_KEY` round-trips through
//! [`peko_session::key::parse_session_key`] with `parts.agent` = the
//! calling principal's name — that is the whole contract, since the
//! `ExecuteTool` handler resolves attribution from exactly that
//! segment. On the agentic-loop path `ToolContext.session_id` carries
//! the session UUID, so the key is constructed as
//! `agent:{principal}:workflow:{session_uuid}`; on a nested
//! (workflow→`ExecuteTool`) path the handler threads the parent's
//! session key through, and it is reused verbatim.
//!
//! ## Guardrails (D8)
//!
//! - **Recursion**: `PEKO_WORKFLOW_DEPTH` at/above
//!   [`MAX_WORKFLOW_DEPTH`] refuses the spawn. The depth is
//!   server-derived: the `ExecuteTool` handler stamps it from the
//!   validated run token (`_workflow_depth`, stripped from the wire
//!   otherwise); the process env is the fallback for direct calls.
//! - **Output discipline**: stdout/stderr are captured with a bounded
//!   TAIL ([`OUTPUT_CAP_BYTES`] each) + a truncation marker — nothing
//!   unbounded reaches the caller's context.
//! - **Timeout/abort**: no time limit unless `timeout_ms` is set; on
//!   timeout, abort, or a dropped call the script's process tree is
//!   killed.
//!
//! ## `workflows/` prompt catalog
//!
//! [`WorkspaceWorkflowsPromptHandler`] renders the per-turn catalog of
//! `*.py` files (name + first docstring line) into the tail
//! `<runtime-context>` message — presence = visibility, mirroring the
//! agents/skills handlers (ADR-050).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use peko_session::key::{parse_session_key, sanitize_key_component};
use peko_tools_core::{Tool, ToolContext, ToolError};

use crate::ipc::run_tokens::RunTokenRegistry;
use crate::principal::manager::PrincipalManager;
use crate::principal::Principal;
use crate::tools::builtin::paths::is_name_on_disk;

/// Synthetic tool name surfaced to the LLM. Single source of truth so
/// registration sites (daemon) and tests don't drift. Also read by the
/// `ExecuteTool` handler, which stamps `_workflow_depth` into calls
/// carrying a validated run token.
pub const WORKFLOW_TOOL_NAME: &str = "Workflow";

/// Maximum workflow nesting depth (ADR-061 D8). A workflow running at
/// this depth may not spawn another workflow — agent → wf(1) → wf(2)
/// is the deepest legal chain.
pub const MAX_WORKFLOW_DEPTH: u32 = 2;

/// Per-stream capture cap; the TAIL is kept when a stream overflows.
const OUTPUT_CAP_BYTES: usize = 16 * 1024;
/// Marker prepended to a truncated stream (the kept portion is the
/// tail, so the marker sits at the top).
const TRUNCATION_MARKER: &str = "[… truncated by peko: showing the last 16 KiB …]\n";
/// Extra lifetime minted onto a run token past the run timeout.
const RUN_TOKEN_TTL_MARGIN: Duration = Duration::from_mins(1);
/// Lease on the run token of a run without a timeout. The runner revokes
/// the token when the run ends; the lease only bounds a token whose
/// revoke never ran (the daemon died mid-run invalidates it anyway).
const UNCAPPED_RUN_TOKEN_TTL: Duration = Duration::from_hours(24 * 30);

/// `Workflow` runner tool.
///
/// Holds a `Weak<PrincipalManager>` (caller resolution, same pattern
/// as `ModelCallTool`) and the daemon-shared `RunTokenRegistry` it
/// mints spawn tokens from.
pub struct WorkflowTool {
    principals: Weak<PrincipalManager>,
    run_tokens: Arc<RunTokenRegistry>,
}

impl WorkflowTool {
    /// Construct with the daemon's principal manager + run-token
    /// registry.
    #[must_use]
    pub fn new(principals: Weak<PrincipalManager>, run_tokens: Arc<RunTokenRegistry>) -> Self {
        Self {
            principals,
            run_tokens,
        }
    }

    /// Resolve the calling principal server-side from
    /// `ctx.principal_name`. Fail-closed: the runner never spawns an
    /// unattributed process.
    async fn resolve_caller(&self, ctx: &ToolContext) -> anyhow::Result<Arc<Principal>> {
        let name = ctx
            .principal_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("Workflow runs only for a peko; this call names none"))?;
        let manager = self
            .principals
            .upgrade()
            .ok_or_else(|| anyhow!("Workflow is not available: the engine is stopping"))?;
        manager
            .get_by_name(name)
            .await
            .ok_or_else(|| anyhow!("Workflow: there is no peko '{name}'"))
    }
}

impl std::fmt::Debug for WorkflowTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowTool").finish_non_exhaustive()
    }
}

#[async_trait]
impl Tool for WorkflowTool {
    fn name(&self) -> &'static str {
        WORKFLOW_TOOL_NAME
    }

    fn description(&self) -> String {
        "Run a Python script from your `workflows/` folder, with your workspace as its working \
         directory. It can call your tools: `from peko_workflow import tools; \
         tools.call(\"ModelCall\", prompt=\"…\")`, and run many agents at once with \
         `agent` and `parallel` from the same library (see the `cross-check` skill). On Windows \
         these raise an error: not possible there yet. Returns the exit code and the last 16 KiB each of stdout and stderr. A long \
         call may move to the background (see Async)."
            .to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "A `.py` file in `workflows/`, e.g. `triage.py`."
                },
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Arguments for the script."
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Limit in ms (default none); at the limit the script and what it started are killed."
                },
                "input": {
                    "description": "Written to the script's stdin (an object as JSON), e.g. a sample payload for a hook's workflow."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    fn parallelizable(&self) -> bool {
        // Subprocess spawn with per-run env/cwd; exclusive like Bash.
        false
    }

    async fn execute(&self, _params: Value) -> anyhow::Result<Value> {
        // The funnel always routes through `execute_with_context`;
        // without a ToolContext there is no principal to attribute the
        // spawn to, so the bare entry point refuses.
        Err(ToolError::Other(
            "Workflow requires a ToolContext (principal attribution); \
             invoke it through the extension funnel, not Tool::execute"
                .to_string(),
        )
        .into())
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        if ctx.is_aborted() {
            return Err(ToolError::Aborted.into());
        }

        // ── 1. Parse arguments ───────────────────────────────────────
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("Workflow: `path` is required"))?;
        let args: Vec<String> = params
            .get("args")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let timeout_ms = params
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .filter(|&t| t > 0);
        // ADR-143 D12: a JSON value for the script's stdin, so a peko can
        // try a hook's workflow on a sample payload.
        let input = params.get("input").filter(|v| !v.is_null()).cloned();

        // ── 2. Recursion guard (D8) — server-derived depth first ─────
        // `_workflow_depth` arrives via the ExecuteTool handler (stamped
        // from the validated run token); the env var is the fallback for
        // direct (non-IPC) invocations. Both default to 0.
        let caller_depth = params
            .get("_workflow_depth")
            .and_then(Value::as_u64)
            .and_then(|d| u32::try_from(d).ok())
            .or_else(|| {
                std::env::var("PEKO_WORKFLOW_DEPTH")
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
            })
            .unwrap_or(0);
        if caller_depth >= MAX_WORKFLOW_DEPTH {
            bail!(
                "Workflow refused: this script already runs at nesting depth \
                 {caller_depth}, the most there is, so it cannot start another \
                 workflow"
            );
        }

        // ── 3. Caller attribution (server-side) ──────────────────────
        let principal = self.resolve_caller(ctx).await?;
        let principal_name = principal.name().await;
        let workspace = principal.workspace_path.clone();

        // ── 4. Path guard: canonicalize inside <workspace>/workflows ──
        let script = resolve_workflow_path(&workspace, path)?;

        // ── 5. Interpreter ───────────────────────────────────────────
        let (python, python_args) = find_python().await?;

        // ── 6. Identity env (D6) + run token ─────────────────────────
        let session_key = workflow_session_key(&principal_name, ctx.session_id.as_deref());
        // Caller-awareness: the token records the session-tree NODE the
        // tool was invoked from, so the ExecuteTool handler can thread
        // it back into `ToolContext.session_id` on every callback —
        // tree-relative tools then classify the workflow caller as that
        // node. On a nested (workflow→ExecuteTool→Workflow) call the
        // handler already threaded the parent's resolved node id into
        // this ctx, so the SAME node id propagates into the child's
        // token automatically.
        let caller_session_id = detect_caller_session_id(ctx.session_id.as_deref());
        let run_token = self.run_tokens.mint(
            &principal_name,
            &session_key,
            caller_depth + 1,
            caller_session_id,
            // ADR-078: the workflow's callbacks act as its caller.
            Some(ctx.acting_for()),
            // ADR-079: and name this call as their parent.
            ctx.call_id.clone(),
            timeout_ms.map_or(UNCAPPED_RUN_TOKEN_TTL, |ms| {
                Duration::from_millis(ms) + RUN_TOKEN_TTL_MARGIN
            }),
        );
        // The token dies with the run it was minted for, however the
        // call ends (exit, timeout, abort, spawn error, or a drop). Unless
        // the script ended by itself, the calls it was waiting for stop too.
        let mut run_guard = RunTokenGuard {
            registry: &self.run_tokens,
            token: &run_token,
            script_ended: false,
        };
        let env = build_workflow_env(
            &workspace,
            &principal,
            &session_key,
            &run_token,
            caller_depth + 1,
            &ctx.acting_for(),
        );

        // ── 7. Spawn with bounded capture ────────────────────────────
        let started = Instant::now();
        let mut command = tokio::process::Command::new(python);
        command
            .args(python_args)
            .arg(&script)
            .args(&args)
            .current_dir(&workspace)
            .env_clear()
            .envs(&env)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // Timeout, abort, and a dropped call kill the script and every
        // process it started.
        let (mut child, tree) = crate::tools::builtin::process::spawn_group_with_stdin(
            &mut command,
            if input.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            },
        )
        .map_err(|e| anyhow!("Workflow: failed to spawn python3 for '{path}': {e}"))?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            use tokio::io::AsyncWriteExt as _;
            let body = match input {
                Value::String(text) => text.into_bytes(),
                other => serde_json::to_vec(&other).unwrap_or_default(),
            };
            tokio::spawn(async move {
                let _ = stdin.write_all(&body).await;
                let _ = stdin.shutdown().await;
            });
        }

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_task = tokio::spawn(async move {
            match stdout_pipe.as_mut() {
                Some(pipe) => read_tail(pipe, OUTPUT_CAP_BYTES).await,
                None => (Vec::new(), false),
            }
        });
        let stderr_task = tokio::spawn(async move {
            match stderr_pipe.as_mut() {
                Some(pipe) => read_tail(pipe, OUTPUT_CAP_BYTES).await,
                None => (Vec::new(), false),
            }
        });

        enum Outcome {
            Exited(std::process::ExitStatus),
            TimedOut,
            Aborted,
        }
        let outcome = {
            let mut abort_rx = ctx.abort_signal();
            tokio::select! {
                status = child.wait() => {
                    match status {
                        Ok(status) => Outcome::Exited(status),
                        Err(e) => {
                            return Err(anyhow!("Workflow: waiting for '{path}' failed: {e}"));
                        }
                    }
                }
                () = async {
                    match timeout_ms {
                        Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                        None => std::future::pending().await,
                    }
                } => Outcome::TimedOut,
                // A closed channel is not an abort: the call detached to
                // the background and its run moved on.
                () = async {
                    if abort_rx.wait_for(|aborted| *aborted).await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => Outcome::Aborted,
            }
        };

        if matches!(outcome, Outcome::TimedOut | Outcome::Aborted) {
            drop(tree);
            let _ = child.wait().await;
        } else {
            tree.disarm();
            run_guard.script_ended = true;
        }
        drop(run_guard);

        let (stdout_tail, stdout_truncated) = stdout_task.await.unwrap_or_default();
        let (stderr_tail, stderr_truncated) = stderr_task.await.unwrap_or_default();
        let stdout = render_stream(&stdout_tail, stdout_truncated);
        let stderr = render_stream(&stderr_tail, stderr_truncated);
        let duration_ms = started.elapsed().as_millis() as u64;

        match outcome {
            Outcome::Aborted => Err(ToolError::Aborted.into()),
            Outcome::TimedOut => Ok(json!({
                "workflow": path,
                "success": false,
                "timed_out": true,
                "exit_code": Value::Null,
                "duration_ms": duration_ms,
                "stdout": stdout,
                "stderr": stderr,
                "stdout_truncated": stdout_truncated,
                "stderr_truncated": stderr_truncated,
            })),
            Outcome::Exited(status) => Ok(json!({
                "workflow": path,
                "success": status.success(),
                "timed_out": false,
                "exit_code": status.code(),
                "duration_ms": duration_ms,
                "stdout": stdout,
                "stderr": stderr,
                "stdout_truncated": stdout_truncated,
                "stderr_truncated": stderr_truncated,
            })),
        }
    }
}

/// Ends a run token with the run that holds it. A script that was killed
/// (stopped, timed out, or its call dropped) takes the calls it was waiting
/// for with it: workers would otherwise go on, at a cost, for no one.
struct RunTokenGuard<'a> {
    registry: &'a RunTokenRegistry,
    token: &'a str,
    script_ended: bool,
}

impl Drop for RunTokenGuard<'_> {
    fn drop(&mut self) {
        if self.script_ended {
            self.registry.revoke(self.token);
        } else {
            self.registry.stop(self.token);
        }
    }
}

/// Resolve `rel` to a canonical path inside `<workspace>/workflows/`,
/// refusing whatever ends up outside it (another folder, `..`, a symlink),
/// missing files, and non-`.py` targets. `rel` may leave out `.py`, start
/// with `workflows/` as the prompt's catalog prints it, or be absolute; the
/// file's name must be spelled as it is on disk.
pub(crate) fn resolve_workflow_path(workspace: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let root = workspace.join("workflows");
    let canonical_root = root.canonicalize().map_err(|_| {
        anyhow!(
            "Workflow: no workflows/ directory in the peko workspace ({})",
            root.display()
        )
    })?;
    let mut path = PathBuf::from(rel);
    if path.extension().is_none() {
        path.set_extension("py");
    }
    // Joining an absolute path gives that path; the check below keeps it
    // inside the folder.
    let mut candidate = root.join(&path);
    if !is_name_on_disk(&candidate) {
        if let Ok(inner) = path.strip_prefix("workflows") {
            candidate = root.join(inner);
        }
    }
    // canonicalize resolves symlinks, so a symlink pointing outside the
    // root fails the starts_with check below.
    let found = is_name_on_disk(&candidate)
        .then(|| candidate.canonicalize().ok())
        .flatten();
    let canonical = found.ok_or_else(|| {
        let names: Vec<String> = workflows_dir_fingerprint(&root)
            .into_iter()
            .flatten()
            .map(|(name, ..)| name)
            .collect();
        anyhow!(
            "Workflow: '{rel}' not found. In workflows/: {}",
            if names.is_empty() {
                "nothing yet".to_string()
            } else {
                names.join(", ")
            }
        )
    })?;
    if !canonical.starts_with(&canonical_root) {
        bail!("Workflow: '{rel}' escapes the workflows/ directory; only scripts in it can run");
    }
    if !canonical.is_file() {
        bail!("Workflow: '{rel}' is not a file");
    }
    if canonical.extension().and_then(|e| e.to_str()) != Some("py") {
        bail!("Workflow: '{rel}' is not a Python (.py) file");
    }
    Ok(canonical)
}

/// Detect the calling tree node from `ToolContext.session_id` for the
/// run token's `caller_session_id` field.
///
/// Only a bare canonical session UUID identifies a node: the engine
/// sets `ctx.session_id` to the live session's UUID on agent-loop
/// calls, and (post-handler-threading) a nested `Workflow` call carries
/// the parent's resolved node UUID. Anything key-shaped
/// (`agent:{p}:workflow:…`, cron origin keys) or absent maps to `None`
/// — the `ExecuteTool` handler then keeps threading the session-key
/// string (dangling, fail-closed — today's behavior).
///
/// Uses the strict [`peko_session::SessionId::parse`] (NOT
/// `SessionId::from`, which v5-derives any string into a phantom UUID —
/// a key string must NOT become a synthetic node), normalizing to the
/// canonical lowercase hyphenated form the ownership layer compares
/// against stored metadata.
fn detect_caller_session_id(session_id: Option<&str>) -> Option<String> {
    let raw = session_id?.trim();
    if raw.is_empty() {
        return None;
    }
    peko_session::SessionId::parse(raw).map(|id| id.to_string())
}

/// Build the session key injected as `PEKO_SESSION_KEY` (D6). The key
/// must round-trip through `parse_session_key` with `agent` = the
/// calling principal's name — that segment is what `ExecuteTool`'s
/// attribution resolves from.
///
/// - Nested path (workflow → `ExecuteTool` → `Workflow`): the handler
///   threads the parent's session key into `ToolContext.session_id`;
///   it already names this principal, so reuse it verbatim.
/// - Agent-loop path: `ctx.session_id` carries the session UUID; wrap
///   it as `agent:{principal}:workflow:{uuid}`.
/// - No session context: `agent:{principal}:workflow:direct`.
fn workflow_session_key(principal_name: &str, session_id: Option<&str>) -> String {
    match session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(key) if parse_session_key(key).agent == principal_name => key.to_string(),
        Some(uuid) => format!(
            "agent:{}:workflow:{}",
            sanitize_key_component(principal_name),
            sanitize_key_component(uuid)
        ),
        None => format!(
            "agent:{}:workflow:direct",
            sanitize_key_component(principal_name)
        ),
    }
}

/// The minimal child environment (D6): platform usability vars only,
/// plus the PEKO identity set. The daemon's full env is never
/// inherited — secrets must not leak into workflow processes.
/// The Python 3 interpreter workflows run with, and the arguments that go
/// before the script.
///
/// `python3` on PATH. On Windows Python is usually `python` or the `py`
/// launcher, and the `python3` found first is often the Microsoft Store's
/// App Execution Alias: a stub that only offers the Store and exits 9009
/// while Python isn't installed from it. So on Windows each candidate is
/// tried in turn and kept only if it really runs Python 3.
pub(crate) async fn find_python() -> anyhow::Result<(PathBuf, &'static [&'static str])> {
    #[cfg(not(windows))]
    {
        which::which("python3").map(|p| (p, &[][..])).map_err(|_| {
            anyhow!(
                "Workflow: `python3` not found on PATH — install Python 3 (or put a \
                 `python3` shim on PATH) to run workflows"
            )
        })
    }
    #[cfg(windows)]
    {
        const CANDIDATES: [(&str, &[&str]); 3] =
            [("python3", &[]), ("python", &[]), ("py", &["-3"])];
        for (name, args) in CANDIDATES {
            let Ok(exe) = which::which(name) else {
                continue;
            };
            let probe = tokio::process::Command::new(&exe)
                .args(args)
                .args(["-c", "import sys; sys.exit(sys.version_info[0] != 3)"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .status();
            if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_secs(10), probe).await {
                if status.success() {
                    return Ok((exe, args));
                }
            }
        }
        Err(anyhow!(
            "Workflow: no Python 3 found — tried `python3`, `python` and `py -3` on \
             PATH (the Microsoft Store's `python3` alias doesn't count until Python \
             is installed from it). Install Python 3 to run workflows"
        ))
    }
}

/// The `peko_workflow` SDK a workflow imports to call back into the engine,
/// shipped with the runtime (a copy of `sdks/python/peko_workflow`; a test
/// keeps them equal). Without it a workflow, or a hook that runs one
/// (ADR-143), could not call `ModelCall` on a computer where nobody
/// installed the SDK.
const SDK_FILES: &[(&str, &str)] = &[
    (
        "__init__.py",
        include_str!("../../resources/python/peko_workflow/__init__.py"),
    ),
    (
        "client.py",
        include_str!("../../resources/python/peko_workflow/client.py"),
    ),
    (
        "tools.py",
        include_str!("../../resources/python/peko_workflow/tools.py"),
    ),
    (
        "agents.py",
        include_str!("../../resources/python/peko_workflow/agents.py"),
    ),
];

/// The folder holding the bundled SDK, written on first use under the
/// engine's own folder (`<config>/runtime/python`), for `PYTHONPATH`.
/// `None` when it cannot be written; the workflow then needs the SDK
/// installed.
pub(crate) fn sdk_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let root = crate::common::paths::PathResolver::new()
            .runtime_dir()
            .join("python");
        let package = root.join("peko_workflow");
        std::fs::create_dir_all(&package).ok()?;
        for (name, text) in SDK_FILES {
            let file = package.join(name);
            if std::fs::read_to_string(&file).ok().as_deref() != Some(*text) {
                std::fs::write(&file, text).ok()?;
            }
        }
        Some(root)
    })
    .clone()
}

pub(crate) fn build_workflow_env(
    workspace: &Path,
    principal: &Principal,
    session_key: &str,
    run_token: &str,
    depth: u32,
    acting_for: &peko_tools_core::ActingFor,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    // Presence-filtered platform passthrough: PATH (interpreter lookup
    // for anything the script itself shells out to), HOME (python's
    // user dirs), locale + temp dirs, Windows process basics.
    for key in [
        "PATH",
        "HOME",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TEMP",
        "TMP",
        "SystemRoot",
        "COMSPEC",
        "USERPROFILE",
    ] {
        if let Ok(value) = std::env::var(key) {
            env.insert(key.to_string(), value);
        }
    }
    env.insert(
        crate::ipc::DAEMON_SOCK_ENV.to_string(),
        crate::ipc::default_socket_path()
            .to_string_lossy()
            .to_string(),
    );
    env.insert(
        "PEKO_WORKSPACE".to_string(),
        workspace.to_string_lossy().to_string(),
    );
    env.insert("PEKO_PRINCIPAL_ID".to_string(), principal.id.0.clone());
    env.insert("PEKO_SESSION_KEY".to_string(), session_key.to_string());
    env.insert("PEKO_RUN_TOKEN".to_string(), run_token.to_string());
    env.insert("PEKO_WORKFLOW_DEPTH".to_string(), depth.to_string());
    // Whom the run is for, set by the engine from the run's stamp and
    // never from the model's arguments: a script that serves one person
    // (their orders, their account) keys on this, not on an input the
    // conversation could have chosen.
    env.insert("PEKO_ACTING_FOR".to_string(), acting_for.actor.clone());
    env.insert(
        "PEKO_ACTING_FOR_TRUST".to_string(),
        acting_for.trust.as_str().to_string(),
    );
    // The bundled SDK first; an installed one still loads when the copy
    // could not be written.
    if let Some(sdk) = sdk_dir() {
        let path = match std::env::var("PYTHONPATH") {
            Ok(existing) if !existing.is_empty() => format!(
                "{}{}{existing}",
                sdk.display(),
                if cfg!(windows) { ';' } else { ':' }
            ),
            _ => sdk.display().to_string(),
        };
        env.insert("PYTHONPATH".to_string(), path);
    }
    env
}

/// Read a child stream to EOF, keeping only the last `cap` bytes.
/// Returns `(tail, truncated)`.
pub(crate) async fn read_tail(
    reader: &mut (impl AsyncReadExt + Unpin),
    cap: usize,
) -> (Vec<u8>, bool) {
    let mut buf: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > cap {
                    let excess = buf.len() - cap;
                    buf.drain(..excess);
                    truncated = true;
                }
            }
        }
    }
    (buf, truncated)
}

/// Render a captured stream for the result JSON: lossy UTF-8, with the
/// truncation marker prepended when the tail was cut.
fn render_stream(tail: &[u8], truncated: bool) -> String {
    let text = String::from_utf8_lossy(tail);
    if truncated {
        format!("{TRUNCATION_MARKER}{text}")
    } else {
        text.into_owned()
    }
}

// ────────────────────────────────────────────────────────────────────
// `workflows/` prompt catalog (D1, phase 2b)
// ────────────────────────────────────────────────────────────────────

/// Default priority for the workflows-catalog prompt section. Sits just
/// under the agents/skills catalogs (both 90).
pub const WORKFLOW_CATALOG_HOOK_PRIORITY: i32 = 88;

/// Hard cap on the rendered workflows catalog (same budget as the
/// skills catalog); on overflow whole lines are dropped from the end
/// and a directory-listing pointer is appended.
const WORKFLOWS_CATALOG_MAX_BYTES: usize = 8 * 1024;

/// Cache key: per-file `(relative_path, mtime, len)` stats for every
/// `*.py` in the workflows dir, sorted by path for determinism.
type DirFingerprint = Vec<(String, SystemTime, u64)>;

/// Workspace-scanning handler for the `workflows` prompt section.
///
/// Registered once per core (see `principal/context.rs`). At invoke
/// time it reads the run's workspace from `PromptSectionInput`,
/// scans `<workspace>/workflows/*.py`, and
/// renders one line per workflow: `- {name}: {first docstring line}
/// (workflows/{name}.py)`. Presence = visibility (ADR-050); no
/// capability filter. A missing dir / no workspace yields
/// `None` so the section is stripped.
#[derive(Debug, Default)]
pub struct WorkspaceWorkflowsPromptHandler {
    cache: Mutex<Option<(DirFingerprint, String)>>,
}

impl WorkspaceWorkflowsPromptHandler {
    /// Create a new workspace-scanning workflows handler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn render_catalog(&self, workspace: &str) -> Option<String> {
        let workflows_dir = Path::new(workspace).join("workflows");
        let key = workflows_dir_fingerprint(&workflows_dir)?;

        {
            let cache = self.cache.lock().expect("workflows catalog cache poisoned");
            if let Some((cached_key, text)) = &*cache {
                if *cached_key == key {
                    return (!text.is_empty()).then(|| text.clone());
                }
            }
        }

        let text = scan_workflows_dir(&workflows_dir, workspace);

        let mut cache = self.cache.lock().expect("workflows catalog cache poisoned");
        *cache = Some((key, text.clone()));

        (!text.is_empty()).then_some(text)
    }
}

/// Fingerprint every `*.py` directly under `workflows_dir` as
/// `(relative_path, mtime, len)` entries, sorted by path. `None` when
/// the dir doesn't exist (section retracts).
fn workflows_dir_fingerprint(workflows_dir: &Path) -> Option<DirFingerprint> {
    let mut stats = Vec::new();
    for entry in std::fs::read_dir(workflows_dir).ok()?.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("py") {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let rel = path
            .strip_prefix(workflows_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        stats.push((rel, mtime, meta.len()));
    }
    stats.sort();
    Some(stats)
}

#[async_trait]
impl crate::tools::prompt_sections::PromptSectionProvider for WorkspaceWorkflowsPromptHandler {
    fn section(&self) -> &'static str {
        "workflows"
    }

    fn priority(&self) -> i32 {
        WORKFLOW_CATALOG_HOOK_PRIORITY
    }

    async fn render(
        &self,
        input: &crate::tools::prompt_sections::PromptSectionInput,
    ) -> Option<String> {
        let workspace = input.workspace.to_string_lossy().to_string();
        if workspace.is_empty() {
            return None;
        }
        self.render_catalog(&workspace)
    }
}

/// Scan `<workspace>/workflows/*.py` (top level only) and render the
/// catalog, capped at [`WORKFLOWS_CATALOG_MAX_BYTES`]. Unreadable files
/// are skipped; files without a docstring render name-only.
fn scan_workflows_dir(workflows_dir: &Path, workspace: &str) -> String {
    let entries = match std::fs::read_dir(workflows_dir) {
        Ok(entries) => entries,
        Err(_) => return String::new(),
    };

    let mut lines = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("py") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let description = std::fs::read_to_string(&path)
            .ok()
            .and_then(|content| first_docstring_line(&content));
        let line = match description {
            Some(desc) => format!("- {stem}: {desc} (workflows/{stem}.py)"),
            None => format!("- {stem} (workflows/{stem}.py)"),
        };
        lines.push(line);
    }
    // Deterministic ordering — directory iteration order is
    // platform-dependent.
    lines.sort();

    let notice =
        format!("(more workflows in {workspace}/workflows/ — list the directory to see all)");
    crate::tools::prompt_sections::render_capped_lines(&lines, WORKFLOWS_CATALOG_MAX_BYTES, &notice)
}

/// Extract the first text line of a module docstring, if the file opens
/// with one. Shebangs, comments, and blank lines are skipped first;
/// both `"""` and `'''` delimiters are recognized; one-line
/// (`"""text"""`) and multi-line forms both yield their first non-empty
/// line. A file whose first statement is not a docstring returns `None`.
fn first_docstring_line(content: &str) -> Option<String> {
    let mut in_doc = false;
    let mut quote = "";
    for line in content.lines() {
        let trimmed = line.trim();
        if !in_doc {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut matched = false;
            for q in ["\"\"\"", "'''"] {
                if let Some(rest) = trimmed.strip_prefix(q) {
                    in_doc = true;
                    quote = q;
                    matched = true;
                    if let Some(one_line) = rest.strip_suffix(q) {
                        // `"""text"""` form (or the empty `""""""`).
                        let text = one_line.trim();
                        return (!text.is_empty()).then(|| text.to_string());
                    }
                    // Multi-line form: first-line content wins when present.
                    let text = rest.trim();
                    if !text.is_empty() {
                        return Some(text.to_string());
                    }
                    break;
                }
            }
            if !matched {
                return None;
            }
        } else {
            let text = trimmed.trim_end_matches(quote).trim();
            if !text.is_empty() {
                return Some(text.to_string());
            }
            if trimmed.ends_with(quote) {
                // Docstring closed without any content line.
                return None;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::paths::PathResolver;
    use crate::tools::prompt_sections::PromptSectionProvider;

    use crate::principal::config::{
        PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
        PrincipalRoutingConfig,
    };
    use peko_auth::ActorRef;

    use tempfile::TempDir;

    fn principal_config(name: &str) -> crate::principal::PrincipalConfig {
        crate::principal::PrincipalConfig {
            actor_key: None,
            name: name.to_string(),
            id: None,
            did: None,
            owner: ActorRef::User("test-owner".into()),
            identity: PrincipalIdentityConfig::default(),
            intent: PrincipalIntentConfig::default(),
            governance: PrincipalGovernanceConfig::default(),
            routing: PrincipalRoutingConfig::default(),
            exposure: peko_auth::Exposure::Private,
            status: None,
            boot_state: None,
            permissions: vec![],
            preferred_model_id: None,
            quota: None,
            bootstrap: None,
        }
    }

    struct Fixture {
        _temp: TempDir,
        manager: Arc<PrincipalManager>,
        tool: WorkflowTool,
        workspace: PathBuf,
        run_tokens: Arc<RunTokenRegistry>,
    }

    /// PrincipalManager with one principal, plus the Workflow tool wired
    /// to it (mirror of the model_call fixture). The principal's
    /// workspace gets an empty `workflows/` directory.
    async fn fixture(name: &str) -> Fixture {
        let temp = tempfile::tempdir().expect("tempdir");
        std::env::set_var("PEKO_HOME", temp.path());
        peko_identity::init_test_env();

        let path_resolver = PathResolver::with_dirs(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let manager = Arc::new(PrincipalManager::with_path_resolver(
            path_resolver,
            Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        ));
        manager
            .create(principal_config(name))
            .await
            .expect("create principal");
        let workspace = manager
            .get_by_name(name)
            .await
            .expect("principal")
            .workspace_path
            .clone();
        std::fs::create_dir_all(workspace.join("workflows")).expect("workflows dir");

        let run_tokens = Arc::new(RunTokenRegistry::new());
        let tool = WorkflowTool::new(Arc::downgrade(&manager), Arc::clone(&run_tokens));
        Fixture {
            _temp: temp,
            manager,
            tool,
            workspace,
            run_tokens,
        }
    }

    fn ctx_for(principal_name: &str, session_id: Option<&str>) -> ToolContext {
        let ctx =
            ToolContext::default_for_tool(WORKFLOW_TOOL_NAME).with_principal_name(principal_name);
        match session_id {
            Some(id) => ctx.with_session_id(id),
            None => ctx,
        }
    }

    fn write_workflow(workspace: &Path, name: &str, body: &str) {
        std::fs::write(workspace.join("workflows").join(name), body).expect("write workflow");
    }

    async fn python3_available() -> bool {
        find_python().await.is_ok()
    }

    // ── Path guard ───────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn path_guard_refuses_parent_traversal() {
        let fx = fixture("guard").await;
        // An escaping target that exists on disk (so canonicalize
        // succeeds and only the prefix check refuses it).
        let outside = fx.workspace.join("outside.py");
        std::fs::write(&outside, "print('no')").expect("write outside");
        let err = fx
            .tool
            .execute_with_context(json!({"path": "../outside.py"}), &ctx_for("guard", None))
            .await
            .expect_err("traversal must be refused");
        assert!(
            format!("{err:#}").contains("escapes"),
            "error should name the escape: {err:#}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn path_guard_refuses_absolute_path_outside_the_folder() {
        let fx = fixture("guard").await;
        let outside = fx.workspace.join("outside.py");
        std::fs::write(&outside, "print('no')").expect("write outside");
        for path in [outside.clone(), outside.with_extension("")] {
            let err = fx
                .tool
                .execute_with_context(json!({ "path": path }), &ctx_for("guard", None))
                .await
                .expect_err("a path outside the folder must be refused");
            assert!(format!("{err:#}").contains("escapes"), "got: {err:#}");
        }
    }

    /// The catalog prints `(workflows/triage.py)`; that, the bare name and
    /// the absolute path are the same script. A file really at that path
    /// under the folder comes first.
    #[test]
    fn a_workflow_is_found_however_its_path_is_written() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("workflows");
        std::fs::create_dir(&dir).expect("mkdir");
        std::fs::write(dir.join("triage.py"), "").expect("write");
        std::fs::write(dir.join("notes.txt"), "").expect("write");
        let found = |path: &str| resolve_workflow_path(temp.path(), path);
        let script = dir.join("triage.py").canonicalize().expect("canonicalize");
        let absolute = dir.join("triage.py").to_string_lossy().into_owned();
        for path in [
            "triage.py",
            "triage",
            "workflows/triage.py",
            "workflows/triage",
            absolute.as_str(),
        ] {
            assert_eq!(found(path).expect(path), script, "{path}");
        }
        let err = found("workflows/triag.py").unwrap_err().to_string();
        assert_eq!(
            err,
            "Workflow: 'workflows/triag.py' not found. In workflows/: triage.py"
        );
        assert!(found("workflows/../../x.py").is_err());
        // Another spelling a disk may open the same file under is not it.
        std::fs::write(dir.join("caf\u{e9}.py"), "").expect("write");
        assert!(found("caf\u{e9}").is_ok());
        for path in [
            "Triage",
            "TRIAGE.PY",
            "workflows/Triage.py",
            "triage.py.",
            "triage.py ",
            "triage.py::$DATA",
            "cafe\u{301}",
        ] {
            let err = found(path).unwrap_err().to_string();
            assert!(err.contains("not found"), "{path}: {err}");
        }

        std::fs::create_dir(dir.join("workflows")).expect("mkdir");
        std::fs::write(dir.join("workflows/triage.py"), "").expect("write");
        let nested = dir.join("workflows/triage.py").canonicalize().unwrap();
        assert_eq!(found("workflows/triage.py").unwrap(), nested);
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn path_guard_refuses_rooted_and_drive_relative_paths() {
        let fx = fixture("guard").await;
        for path in ["/outside.py", r"\outside.py", r"C:outside.py"] {
            let err = fx
                .tool
                .execute_with_context(json!({"path": path}), &ctx_for("guard", None))
                .await
                .expect_err("rooted and drive-relative paths must be refused");
            assert!(format!("{err:#}").contains("not found"), "got: {err:#}");
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn path_guard_refuses_symlink_escape() {
        let fx = fixture("guard").await;
        let outside = fx._temp.path().join("secret.py");
        std::fs::write(&outside, "print('no')").expect("write outside");
        std::os::unix::fs::symlink(&outside, fx.workspace.join("workflows").join("link.py"))
            .expect("symlink");
        let err = fx
            .tool
            .execute_with_context(json!({"path": "link.py"}), &ctx_for("guard", None))
            .await
            .expect_err("symlink escape must be refused");
        assert!(format!("{err:#}").contains("escapes"), "got: {err:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn path_guard_refuses_non_python_file() {
        let fx = fixture("guard").await;
        write_workflow(&fx.workspace, "run.sh", "#!/bin/sh\n");
        let err = fx
            .tool
            .execute_with_context(json!({"path": "run.sh"}), &ctx_for("guard", None))
            .await
            .expect_err("non-.py must be refused");
        assert!(format!("{err:#}").contains(".py"), "got: {err:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn path_guard_missing_file_is_clear_error() {
        let fx = fixture("guard").await;
        let err = fx
            .tool
            .execute_with_context(json!({"path": "nope.py"}), &ctx_for("guard", None))
            .await
            .expect_err("missing file must error");
        assert!(format!("{err:#}").contains("not found"), "got: {err:#}");
    }

    // ── Depth guard ──────────────────────────────────────────────────

    /// A caller at MAX depth is refused before the filesystem or the
    /// interpreter are touched (works with a nonexistent path).
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn depth_guard_refuses_at_max() {
        let fx = fixture("deep").await;
        let err = fx
            .tool
            .execute_with_context(
                json!({"path": "anything.py", "_workflow_depth": MAX_WORKFLOW_DEPTH}),
                &ctx_for("deep", None),
            )
            .await
            .expect_err("max depth must refuse");
        assert!(format!("{err:#}").contains("nesting depth"), "got: {err:#}");
    }

    /// The env var is the fallback depth channel for direct (non-IPC)
    /// invocations.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn depth_guard_reads_env_fallback() {
        let fx = fixture("depenv").await;
        std::env::set_var("PEKO_WORKFLOW_DEPTH", "2");
        let result = fx
            .tool
            .execute_with_context(json!({"path": "anything.py"}), &ctx_for("depenv", None))
            .await;
        std::env::remove_var("PEKO_WORKFLOW_DEPTH");
        let err = result.expect_err("env depth 2 must refuse");
        assert!(format!("{err:#}").contains("nesting depth"), "got: {err:#}");
    }

    // ── Session-key construction ─────────────────────────────────────

    #[test]
    fn session_key_round_trips_through_parse() {
        // Agent-loop path: UUID wrapped into the workflow namespace.
        let key = workflow_session_key("caller", Some("550e8400-e29b-41d4-a716-446655440000"));
        assert_eq!(
            key,
            "agent:caller:workflow:550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(parse_session_key(&key).agent, "caller");

        // Nested path: a parent workflow's key naming this principal is
        // reused verbatim.
        let parent = "agent:caller:workflow:abc";
        assert_eq!(workflow_session_key("caller", Some(parent)), parent);

        // A foreign key (another principal) is never trusted: it is
        // sanitized into the identifier segment.
        let foreign = workflow_session_key("caller", Some("agent:other:workflow:x"));
        assert_eq!(parse_session_key(&foreign).agent, "caller");

        // No session context: direct marker.
        assert_eq!(
            workflow_session_key("caller", None),
            "agent:caller:workflow:direct"
        );
    }

    // ── Principal attribution ────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn unknown_principal_fails_closed() {
        let fx = fixture("known").await;
        write_workflow(&fx.workspace, "ok.py", "print('hi')\n");
        let err = fx
            .tool
            .execute_with_context(json!({"path": "ok.py"}), &ctx_for("ghost", None))
            .await
            .expect_err("unknown principal must error");
        assert!(format!("{err:#}").contains("ghost"), "got: {err:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn missing_principal_context_fails_closed() {
        let fx = fixture("known").await;
        write_workflow(&fx.workspace, "ok.py", "print('hi')\n");
        let ctx = ToolContext::default_for_tool(WORKFLOW_TOOL_NAME);
        let err = fx
            .tool
            .execute_with_context(json!({"path": "ok.py"}), &ctx)
            .await
            .expect_err("missing principal context must error");
        assert!(format!("{err:#}").contains("peko"), "got: {err:#}");
    }

    // ── Interpreter resolution ───────────────────────────────────────

    /// With PATH shadowed to an empty dir, interpreter resolution fails
    /// with a message naming `python3`. Serial + restore because PATH is
    /// process-global.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn missing_interpreter_is_clear_error() {
        let fx = fixture("nointerp").await;
        write_workflow(&fx.workspace, "ok.py", "print('hi')\n");
        let saved = std::env::var("PATH").ok();
        let empty = fx._temp.path().join("empty-path");
        std::fs::create_dir(&empty).expect("empty dir");
        std::env::set_var("PATH", &empty);
        let result = fx
            .tool
            .execute_with_context(json!({"path": "ok.py"}), &ctx_for("nointerp", None))
            .await;
        match saved {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        let err = result.expect_err("missing interpreter must error");
        assert!(format!("{err:#}").contains("python3"), "got: {err:#}");
    }

    // ── Subprocess behavior (python3-gated) ──────────────────────────

    /// Exercise the real child agent loop and dispatcher, rather than
    /// supplying the Workflow tool's context by hand. Peer ingress and
    /// cron Agent jobs use this same executor path.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn spawned_and_resumed_turns_can_execute_workflow() {
        use crate::agents::subagent_executor::{ExecutionConfig, SubagentExecutor};
        use peko_providers::core::ProviderRuntimeOptions;

        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("workflow-child-context").await;
        let principal = fx
            .manager
            .get_by_name("workflow-child-context")
            .await
            .unwrap();
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling
            .catalog()
            .register(
                Arc::new(WorkflowTool::new(
                    Arc::downgrade(&fx.manager),
                    fx.run_tokens.clone(),
                )),
                crate::tools::metadata::ToolSource::BuiltIn,
                &principal.id,
            )
            .await;
        let sessions = peko_session::manager::SessionManager::new()
            .with_path_resolver(
                Arc::new(peko_session::DefaultPathResolver::with_data_dir(
                    fx._temp.path().join("child-data"),
                )),
                "workflow-child-context",
            )
            .await
            .unwrap();
        let sessions = Arc::new(tokio::sync::RwLock::new(sessions));
        let parent = sessions
            .write()
            .await
            .route(
                &ActorRef::User("owner".into()),
                peko_session::types::ChannelType::Cli,
                "default",
                None,
            )
            .await
            .unwrap()
            .context
            .session_id;
        let mock = peko_providers::MockAdapter::new();
        let provider = Arc::new(
            peko_providers::Provider::new(
                peko_providers::AnyAdapter::Mock(mock.clone()),
                "mock-key",
                ProviderRuntimeOptions {
                    default_model_id: "mock-model".into(),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let executor = SubagentExecutor::new(
            sessions,
            "workflow-child-context",
            principal.id.clone(),
            tooling,
        )
        .with_principal_name("workflow-child-context")
        .with_principal_workspace(fx.workspace.clone())
        .with_provider(provider);
        write_workflow(
            &fx.workspace,
            "marker.py",
            r#"import os, sys
from pathlib import Path
assert os.environ["PEKO_PRINCIPAL_ID"] == sys.argv[2]
Path(os.environ["PEKO_WORKSPACE"], sys.argv[1]).write_text("WORKFLOW_EXECUTED")
"#,
        );
        let config = ExecutionConfig {
            slug: Some("workflow-worker".into()),
            timeout_seconds: 15,
            acting_for: Some(peko_tools_core::ActingFor::runtime()),
            ..Default::default()
        };
        mock.queue_tool_call(
            "workflow-spawn",
            "Workflow",
            json!({"path":"marker.py", "args":["spawn.txt", principal.id.0]}),
        );
        mock.queue_text("done");
        executor
            .execute_and_wait("run the workflow", &parent, config.clone(), 20, None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.workspace.join("spawn.txt")).unwrap(),
            "WORKFLOW_EXECUTED"
        );
        mock.queue_tool_call(
            "workflow-resume",
            "Workflow",
            json!({"path":"marker.py", "args":["resume.txt", principal.id.0]}),
        );
        mock.queue_text("done");
        executor
            .resume_streaming(
                "run it again",
                "/workflow-worker",
                &parent,
                config,
                Arc::new(|_| {}),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.workspace.join("resume.txt")).unwrap(),
            "WORKFLOW_EXECUTED"
        );
    }

    /// A script runs to completion: identity env is injected, args pass
    /// through, and the daemon's own secrets do NOT leak (env_clear).
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn runs_script_and_injects_identity_env() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        write_workflow(
            &fx.workspace,
            "env_dump.py",
            r#"import json, os, sys
keys = ["PEKO_DAEMON_SOCK", "PEKO_WORKSPACE", "PEKO_PRINCIPAL_ID",
        "PEKO_SESSION_KEY", "PEKO_RUN_TOKEN", "PEKO_WORKFLOW_DEPTH",
        "PEKO_ACTING_FOR", "PEKO_ACTING_FOR_TRUST",
        "PEKO_WORKFLOW_TEST_SENTINEL"]
print(json.dumps({k: os.environ.get(k) for k in keys}))
print("argv:" + ",".join(sys.argv[1:]))
"#,
        );
        // Sentinel proves the daemon env is not blanket-inherited.
        std::env::set_var("PEKO_WORKFLOW_TEST_SENTINEL", "should-not-leak");

        let out =
            fx.tool
                .execute_with_context(
                    json!({
                        "path": "env_dump.py",
                        "args": ["one", "two"],
                    }),
                    &ctx_for("runner", Some("550e8400-e29b-41d4-a716-446655440000"))
                        .with_acting_for(peko_tools_core::ActingFor {
                            actor: "visitor:local:cust123".into(),
                            trust: peko_tools_core::Trust::Untrusted,
                            ..peko_tools_core::ActingFor::unattributed()
                        }),
                )
                .await
                .expect("run");
        std::env::remove_var("PEKO_WORKFLOW_TEST_SENTINEL");

        assert_eq!(out["success"], true, "got: {out}");
        assert_eq!(out["exit_code"], 0);
        assert!(out["stdout"].as_str().unwrap().contains("argv:one,two"));

        let env_json = out["stdout"]
            .as_str()
            .unwrap()
            .lines()
            .next()
            .expect("first stdout line");
        let env: serde_json::Value = serde_json::from_str(env_json).expect("env json");

        let ws = fx.workspace.to_string_lossy().to_string();
        assert_eq!(env["PEKO_WORKSPACE"].as_str().unwrap(), ws);
        let principal = fx.manager.get_by_name("runner").await.expect("principal");
        assert_eq!(env["PEKO_PRINCIPAL_ID"].as_str().unwrap(), principal.id.0);
        assert_eq!(
            env["PEKO_SESSION_KEY"].as_str().unwrap(),
            "agent:runner:workflow:550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(env["PEKO_WORKFLOW_DEPTH"].as_str().unwrap(), "1");
        // Whom the run is for comes from its stamp, not its arguments.
        assert_eq!(
            env["PEKO_ACTING_FOR"].as_str().unwrap(),
            "visitor:local:cust123"
        );
        assert_eq!(env["PEKO_ACTING_FOR_TRUST"].as_str().unwrap(), "untrusted");
        let token = env["PEKO_RUN_TOKEN"].as_str().unwrap();
        assert_eq!(token.len(), 43, "32-byte url-safe token");
        assert!(
            env["PEKO_DAEMON_SOCK"]
                .as_str()
                .unwrap()
                .ends_with("daemon.sock"),
            "got: {}",
            env["PEKO_DAEMON_SOCK"].as_str().unwrap()
        );
        assert!(
            env["PEKO_WORKFLOW_TEST_SENTINEL"].is_null(),
            "daemon env must not leak into the workflow"
        );
    }

    /// Non-zero exit is reported as data (`success: false`,
    /// `exit_code`), not as a tool error.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn nonzero_exit_is_reported_not_errored() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        write_workflow(
            &fx.workspace,
            "fail.py",
            "import sys\nprint('oops', file=sys.stderr)\nsys.exit(3)\n",
        );
        let out = fx
            .tool
            .execute_with_context(json!({"path": "fail.py"}), &ctx_for("runner", None))
            .await
            .expect("run");
        assert_eq!(out["success"], false);
        assert_eq!(out["exit_code"], 3);
        assert_eq!(out["timed_out"], false);
        assert!(out["stderr"].as_str().unwrap().contains("oops"));
    }

    /// Output streams are capped: the tail is kept, the marker is
    /// prepended, and the flag is set.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn output_is_capped_to_tail() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        write_workflow(
            &fx.workspace,
            "flood.py",
            "print('a' * (1024 * 1024))\nprint('TAIL-MARKER')\n",
        );
        let out = fx
            .tool
            .execute_with_context(json!({"path": "flood.py"}), &ctx_for("runner", None))
            .await
            .expect("run");
        assert_eq!(out["stdout_truncated"], true, "got: {out}");
        let stdout = out["stdout"].as_str().unwrap();
        assert!(stdout.starts_with(TRUNCATION_MARKER), "marker missing");
        assert_eq!(stdout.lines().last(), Some("TAIL-MARKER"), "tail missing");
        assert!(
            stdout.len() <= TRUNCATION_MARKER.len() + OUTPUT_CAP_BYTES + 16,
            "len: {}",
            stdout.len()
        );
    }

    /// A runaway script is killed at the timeout together with any
    /// process it started; partial output and `timed_out` come back as
    /// data.
    /// `timeout_ms: 0` means no limit, not an instant timeout.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn zero_timeout_means_no_limit() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        write_workflow(&fx.workspace, "quick.py", "print('ok')\n");
        let out = fx
            .tool
            .execute_with_context(
                json!({"path": "quick.py", "timeout_ms": 0}),
                &ctx_for("runner", None),
            )
            .await
            .expect("run");
        assert_eq!(out["timed_out"], false, "got: {out}");
        assert_eq!(out["success"], true, "got: {out}");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn timeout_kills_runaway_script() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        let pid_file = fx.workspace.join("child.pid");
        write_workflow(
            &fx.workspace,
            "hang.py",
            &format!(
                "import subprocess, sys, time\n\
                 child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])\n\
                 open({:?}, 'w').write(str(child.pid))\n\
                 print('start', flush=True)\n\
                 time.sleep(30)\n",
                pid_file.display().to_string()
            ),
        );
        let started = std::time::Instant::now();
        let out = fx
            .tool
            .execute_with_context(
                json!({"path": "hang.py", "timeout_ms": 2000}),
                &ctx_for("runner", None),
            )
            .await
            .expect("run");
        let elapsed = started.elapsed();
        assert_eq!(out["timed_out"], true, "got: {out}");
        assert_eq!(out["success"], false);
        assert_eq!(out["exit_code"], serde_json::Value::Null);
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "kill should be prompt, took {elapsed:?}"
        );
        #[cfg(unix)]
        assert!(
            !crate::tools::builtin::process::tests::still_running_after_grace(&pid_file).await,
            "the script's child outlived the timeout"
        );
    }

    // ── Caller-node detection (mint path) ────────────────────────────

    #[test]
    fn detect_caller_session_id_accepts_only_bare_uuids() {
        // Agent-loop path: the engine hands the live session UUID.
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(detect_caller_session_id(Some(uuid)).as_deref(), Some(uuid));
        // Uppercase normalizes to the canonical lowercase form the
        // ownership layer compares against stored metadata.
        assert_eq!(
            detect_caller_session_id(Some("550E8400-E29B-41D4-A716-446655440000")).as_deref(),
            Some(uuid)
        );
        // Key strings carry no node identity — the handler keeps
        // threading them (dangling, fail-closed).
        assert_eq!(
            detect_caller_session_id(Some("agent:caller:workflow:abc")),
            None
        );
        assert_eq!(
            detect_caller_session_id(Some("agent:caller:cli:default")),
            None
        );
        assert_eq!(detect_caller_session_id(None), None);
        assert_eq!(detect_caller_session_id(Some("")), None);
        assert_eq!(detect_caller_session_id(Some("  ")), None);
        assert_eq!(detect_caller_session_id(Some("not-a-uuid")), None);
    }

    /// The minted run token carries the calling node id: a `Workflow`
    /// call whose `ctx.session_id` is a bare session UUID (the
    /// agent-loop shape — and, post-handler-threading, also the nested
    /// workflow→Workflow shape) mints a token with
    /// `caller_session_id = Some(<that node>)`, so the child's
    /// callbacks classify as the node.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn minted_token_carries_calling_node() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        write_workflow(
            &fx.workspace,
            "token_dump.py",
            "import os\nprint(os.environ['PEKO_RUN_TOKEN'])\nprint(os.environ['PEKO_SESSION_KEY'])\n",
        );
        let node = "550e8400-e29b-41d4-a716-446655440000";
        let out = fx
            .tool
            .execute_with_context(
                json!({"path": "token_dump.py"}),
                &ctx_for("runner", Some(node)),
            )
            .await
            .expect("run");
        assert_eq!(out["success"], true, "got: {out}");
        let stdout = out["stdout"].as_str().unwrap();
        let token = stdout.lines().next().expect("token line");
        // The run's token is revoked once it ends…
        assert!(
            fx.run_tokens.verify(token).is_none(),
            "revoked after the run"
        );
        // …and it recorded the calling node…
        let entry = fx.run_tokens.minted_entry(token).expect("token was minted");
        assert_eq!(entry.caller_session_id.as_deref(), Some(node));
        assert_eq!(entry.principal_name, "runner");
        // …and the session key wraps the node id into the workflow
        // namespace (attribution envelope).
        let session_key = stdout.lines().nth(1).expect("session key line");
        assert_eq!(session_key, format!("agent:runner:workflow:{node}"));
    }

    /// A no-context invocation (`ctx.session_id` absent) mints a token
    /// with `caller_session_id = None` — the dangling path.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn minted_token_without_context_carries_no_node() {
        if !python3_available().await {
            eprintln!("skipping: python3 not on PATH");
            return;
        }
        let fx = fixture("runner").await;
        write_workflow(
            &fx.workspace,
            "token_dump.py",
            "import os\nprint(os.environ['PEKO_RUN_TOKEN'])\n",
        );
        let out = fx
            .tool
            .execute_with_context(json!({"path": "token_dump.py"}), &ctx_for("runner", None))
            .await
            .expect("run");
        assert_eq!(out["success"], true, "got: {out}");
        let token = out["stdout"].as_str().unwrap().trim().to_string();
        let entry = fx
            .run_tokens
            .minted_entry(&token)
            .expect("token was minted");
        assert_eq!(entry.caller_session_id, None);
        assert_eq!(
            entry.workflow_depth, 1,
            "a top-level run's callbacks are depth 1"
        );
    }

    // ── Prompt catalog ───────────────────────────────────────────────

    fn workflows_input(
        workspace: &std::path::Path,
    ) -> crate::tools::prompt_sections::PromptSectionInput {
        crate::tools::prompt_sections::PromptSectionInput {
            principal_id: "test-principal".to_string(),
            workspace: workspace.to_path_buf(),
            session_id: String::new(),
            channel_port: None,
            acting_for: None,
            project_file: None,
        }
    }

    #[tokio::test]
    async fn workflows_catalog_renders_name_and_docstring() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("workflows");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("triage.py"),
            "#!/usr/bin/env python3\n\"\"\"Triage inbound signals.\"\"\"\nimport os\n",
        )
        .unwrap();
        // Multi-line docstring: first content line wins.
        std::fs::write(
            dir.join("monitor.py"),
            "\"\"\"\nMonitor channels and wake on anomalies.\n\nDetails here.\n\"\"\"\n",
        )
        .unwrap();
        // No docstring → name-only line.
        std::fs::write(dir.join("plain.py"), "print('x')\n").unwrap();
        // Non-Python files are skipped.
        std::fs::write(dir.join("notes.txt"), "not a workflow").unwrap();

        let handler = WorkspaceWorkflowsPromptHandler::new();
        let text = handler
            .render(&workflows_input(temp.path()))
            .await
            .expect("expected catalog text");

        assert!(
            text.contains("- triage: Triage inbound signals. (workflows/triage.py)"),
            "got: {text}"
        );
        assert!(
            text.contains(
                "- monitor: Monitor channels and wake on anomalies. (workflows/monitor.py)"
            ),
            "got: {text}"
        );
        assert!(text.contains("- plain (workflows/plain.py)"), "got: {text}");
        assert!(!text.contains("notes"), "got: {text}");
        // Sorted by name.
        let monitor_pos = text.find("monitor").unwrap();
        let plain_pos = text.find("plain").unwrap();
        let triage_pos = text.find("triage").unwrap();
        assert!(
            monitor_pos < plain_pos && plain_pos < triage_pos,
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn workflows_catalog_passes_through_without_workspace() {
        let handler = WorkspaceWorkflowsPromptHandler::new();
        let temp = TempDir::new().unwrap();
        let result = handler.render(&workflows_input(temp.path())).await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn workflows_catalog_passes_through_on_missing_dir() {
        let temp = TempDir::new().unwrap();
        let handler = WorkspaceWorkflowsPromptHandler::new();
        let result = handler.render(&workflows_input(temp.path())).await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn workflows_catalog_rescans_on_change() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("workflows");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.py"), "\"\"\"First.\"\"\"\n").unwrap();

        let handler = WorkspaceWorkflowsPromptHandler::new();

        let first = handler
            .render(&workflows_input(temp.path()))
            .await
            .expect("catalog");
        assert!(
            first.contains("- a: First. (workflows/a.py)"),
            "got: {first}"
        );
        assert!(!first.contains("b.py"), "got: {first}");

        std::fs::write(dir.join("b.py"), "\"\"\"Second.\"\"\"\n").unwrap();
        let second = handler
            .render(&workflows_input(temp.path()))
            .await
            .expect("catalog");
        assert!(
            second.contains("b.py"),
            "rescan must see the new file: {second}"
        );
    }

    /// A workflow dropped for space is never silent: the catalog points at
    /// the directory even when the line that didn't fit was the last one.
    #[test]
    fn a_dropped_last_workflow_still_gets_the_pointer() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("workflows");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.py"), "\"\"\"Short.\"\"\"\n").unwrap();
        let long = "x".repeat(WORKFLOWS_CATALOG_MAX_BYTES);
        std::fs::write(dir.join("b.py"), format!("\"\"\"{long}\"\"\"\n")).unwrap();
        let ws = temp.path().to_string_lossy().to_string();
        let out = scan_workflows_dir(&dir, &ws);
        assert!(out.starts_with("- a: Short. (workflows/a.py)"), "{out}");
        assert!(!out.contains("- b"), "{out}");
        assert!(
            out.contains("(more workflows in "),
            "b was dropped silently: {out}"
        );
        assert!(out.len() <= WORKFLOWS_CATALOG_MAX_BYTES);
    }

    /// Stream capture keeps exactly the last OUTPUT_CAP_BYTES; a stream of
    /// exactly that size is complete.
    #[tokio::test]
    async fn read_tail_keeps_exactly_the_last_cap_bytes() {
        let exact = vec![b'a'; OUTPUT_CAP_BYTES];
        let (kept, truncated) = read_tail(&mut exact.as_slice(), OUTPUT_CAP_BYTES).await;
        assert_eq!((kept.len(), truncated), (OUTPUT_CAP_BYTES, false));

        let mut over: Vec<u8> = vec![b'a'; 40 * 1024];
        over.extend_from_slice(b"END");
        let (kept, truncated) = read_tail(&mut over.as_slice(), OUTPUT_CAP_BYTES).await;
        assert!(truncated);
        assert_eq!(kept.len(), OUTPUT_CAP_BYTES);
        assert!(kept.ends_with(b"END"));
    }

    /// The caps match what the model is told: the truncation marker names
    /// the kept size, and the catalog shares the skills catalog's 8 KB.
    /// The SDK shipped with the runtime is the one in `sdks/python`.
    #[test]
    fn the_bundled_sdk_is_the_published_one() {
        let sdk = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../sdks/python/peko_workflow/src/peko_workflow/"
        );
        for (name, text) in SDK_FILES {
            let published = std::fs::read_to_string(format!("{sdk}{name}"))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                published.replace("\r\n", "\n"),
                text.replace("\r\n", "\n"),
                "peko-rs/core/src/resources/python/peko_workflow/{name} differs from sdks/python; copy it over"
            );
        }
    }

    /// Run Python `body` against the bundled SDK and a stand-in engine:
    /// `Engine(path, tool, pong=True)` answers pings, and `execute_tool`
    /// with what `tool(params)` returns (`None`: never).
    #[cfg(unix)]
    async fn run_sdk_script(body: &str) {
        run_sdk_script_with(body, &[]).await;
    }

    /// [`run_sdk_script`] with `files` beside the script, in `sys.argv[1]`.
    #[cfg(unix)]
    async fn run_sdk_script_with(body: &str, files: &[(&str, &str)]) {
        let (python, args) = match find_python().await {
            Ok(python) => python,
            Err(_) => {
                eprintln!("skipping: python3 not on PATH");
                return;
            }
        };
        let dir = tempfile::Builder::new()
            .prefix("peko")
            .tempdir_in("/tmp")
            .unwrap();
        let engine = r#"
import json, os, socket, sys, threading, time
from peko_workflow import client as sdk, tools
from peko_workflow import Client, DaemonError
sdk._QUIET_SECS = 0.2
PATH = os.path.join(sys.argv[1], "engine.sock")

class Engine:
    def __init__(self, tool, pong=True):
        if os.path.exists(PATH): os.unlink(PATH)
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
        sock.bind(PATH)
        sock.settimeout(0.05)
        self.tool, self.pong, self.running = tool, pong, True
        self.thread = threading.Thread(target=self.serve, args=(sock,), daemon=True)
        self.thread.start()
    def serve(self, sock):
        while self.running:
            try: data, peer = sock.recvfrom(65536)
            except socket.timeout: continue
            request = json.loads(data)
            if request["type"] == "ping":
                if self.pong: self.answer(sock, peer, {"type": "pong", "request_id": request["request_id"]})
            else:
                threading.Thread(target=self.run, args=(sock, peer, request), daemon=True).start()
        sock.close()
    def run(self, sock, peer, request):
        result = self.tool(request["params"])
        if result is not None:
            self.answer(sock, peer, {"type": "tool_executed", "request_id": request["request_id"],
                "content": "", "result": result, "success": True, "truncated": False})
    def answer(self, sock, peer, packet):
        try: sock.sendto(json.dumps(packet).encode(), peer)
        except OSError: pass
    def stop(self):
        self.running = False
        self.thread.join()

def connect(**kw):
    return Client(socket_path=PATH, session_key="s", workspace="", **kw).connect()

def refused(client, **kw):
    started = time.monotonic()
    try: tools.call("Agent", _client=client, **kw)
    except DaemonError as e:
        assert time.monotonic() - started < 10, "noticed too late"
        return str(e)
    raise AssertionError("the call returned")
"#;
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let script = dir.path().join("check.py");
        std::fs::write(&script, format!("{engine}\n{body}")).unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(50),
            tokio::process::Command::new(python)
                .args(args)
                .arg(&script)
                .arg(dir.path())
                .env(
                    "PYTHONPATH",
                    concat!(env!("CARGO_MANIFEST_DIR"), "/src/resources/python"),
                )
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("the script did not end")
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A workflow's tool call has no time limit of its own; `_timeout`
    /// sets one. Calls from several threads each get their own answer.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_workflow_waits_as_long_as_its_tool_takes() {
        run_sdk_script(
            r#"
def slow(params):
    time.sleep(params["secs"])
    return params["secs"]
engine = Engine(slow)
client = connect()
assert client.timeout is None, client.timeout
assert tools.call("Agent", _client=client, secs=2) == 2
assert "0.5s" in refused(client, _timeout=0.5, secs=1)
# The late answer is not taken for the next call's.
assert tools.call("Agent", _client=client, secs=0.6) == 0.6

got = {}
def one(secs): got[secs] = tools.call("Agent", _client=client, secs=secs)
threads = [threading.Thread(target=one, args=(s,), daemon=True) for s in (0.5, 0.3, 0.1)]
for t in threads: t.start()
for t in threads: t.join(10)
assert got == {0.5: 0.5, 0.3: 0.3, 0.1: 0.1}, got
"#,
        )
        .await;
    }

    /// `agent` gives a worker's text, or JSON that fits the schema, asking
    /// the same session again when it does not; `parallel` runs calls side
    /// by side, up to its limit, and keeps the order.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_workflow_runs_agents_side_by_side_and_gets_checked_json() {
        run_sdk_script(
            r#"
import contextlib, io
from peko_workflow import AgentError, ToolError, agent, agents, parallel
os.environ.update(PEKO_DAEMON_SOCK=PATH, PEKO_SESSION_KEY="s", PEKO_WORKSPACE="/tmp")
agents._BUSY_RETRY_SECS = 0.05
calls, live, most, lock = [], 0, 0, threading.Lock()
answers = {}
def worker(params):
    global live, most
    with lock:
        calls.append(params); live += 1; most = max(most, live)
    time.sleep(0.2)
    with lock: live -= 1
    given = answers.get(params["prompt"].split("\n")[0])
    if callable(given): return given(params)
    return {"status": "completed", "output": given or params["prompt"].upper()}
engine = Engine(worker)

# Text; the call waits for its result, in a session of its own.
assert agent("hi") == "HI"
assert calls[0]["wait"] is True and calls[0]["action"] == "new", calls
assert agent("again") == "AGAIN" and calls[0]["path"] != calls[1]["path"]

# Side by side, never over the limit, in order.
started = time.monotonic()
assert parallel(agent, ["a", "b", "c", "d", "e", "f"], limit=3) == list("ABCDEF")
assert most == 3, most
assert time.monotonic() - started < 1.0, "one after another"
assert parallel(agent, []) == []

# JSON in a fence is read; one that does not fit is asked for again.
schema = {"type": "object", "required": ["n"], "properties": {"n": {"type": "integer"}}}
answers["count"] = "Sure [1]:\n```json\n{\"n\": 3}\n```"
assert agent("count", schema=schema) == {"n": 3}
del calls[:]
answers["bad"] = '{"n": "three"}'
answers['Your last answer cannot be used: the answer\'s "n" must be of type integer. Give it again as only a JSON value that fits this JSON Schema:'] = '{"n": 4}'
assert agent("bad", schema=schema) == {"n": 4}
assert len(calls) == 2 and calls[0]["path"] == calls[1]["path"], calls
answers["never"] = "no"
answers['Your last answer cannot be used: it holds no JSON. Give it again as only a JSON value that fits this JSON Schema:'] = "no"
try: agent("never", schema=schema)
except AgentError as e: assert "no JSON" in str(e), e
else: raise AssertionError("accepted")

# A question back, and an answer too long to pass on, are errors.
answers["asks"] = lambda p: {"status": "completed", "output": "?", "needs_input": True, "questions": ["which?"]}
# One failure leaves a gap and a line on stderr; all failing raises.
err = io.StringIO()
with contextlib.redirect_stderr(err):
    assert parallel(agent, ["x", "asks", "y"]) == ["X", None, "Y"]
assert "item 2 of 3 failed" in err.getvalue() and "which?" in err.getvalue(), err.getvalue()
with contextlib.redirect_stderr(err):
    try: parallel(agent, ["asks", "asks"])
    except AgentError: pass
    else: raise AssertionError("all failed, none said")

# At the limit of live runs the agent waits its turn.
busy = [ToolError("Agent", '{"error_type": "ConcurrentLimitExceeded"}')] * 2
real = tools.call
def call(name, **params):
    if busy: raise busy.pop()
    return real(name, **params)
tools.call = call
assert agent("late") == "LATE" and not busy
"#,
        )
        .await;
    }

    /// The script the `cross-check` skill has a peko save runs as written:
    /// it merges the claims, sets two skeptics on each, tells the judge what
    /// each claim came to, and leaves the report in a file.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_cross_check_skills_script_runs_as_written() {
        let skill =
            include_str!("../../resources/skills/cross-check/SKILL.md").replace("\r\n", "\n");
        let script = skill
            .split_once("```python\n")
            .and_then(|(_, rest)| rest.split_once("\n```"))
            .expect("the skill holds its script")
            .0;
        let body = r#"
import io
os.chdir(sys.argv[1])
os.environ.update(PEKO_DAEMON_SOCK=PATH, PEKO_SESSION_KEY="s", PEKO_WORKSPACE=sys.argv[1])
seen, lock = [], threading.Lock()
def claims(*names): return json.dumps({"claims": [{"claim": n, "evidence": "e"} for n in names]})
def worker(params):
    prompt = params["prompt"]
    with lock:
        seen.append(params)
        nth = sum("Someone claims: split" in p["prompt"] for p in seen)
    if "Your angle" in prompt:
        if "only this: broken" in prompt: out = "no answer"
        else: out = claims("true", "false", "split")
    elif "cannot be used" in prompt: out = "still none"
    elif prompt.startswith("Merge"): out = claims("true", "false", "split")
    elif "Try to prove them wrong" in prompt:
        wrong = "claims: false" in prompt or ("claims: split" in prompt and nth == 1)
        out = json.dumps({"refuted": wrong, "reason": "looked"})
    else: out = "THE REPORT"
    return {"status": "completed", "output": out}
engine = Engine(worker)
out, sys.stdout = sys.stdout, io.StringIO()
sys.stdin = io.StringIO(json.dumps({"task": "T", "angles": ["one", "two", "broken"], "skeptic_model": "small"}))
exec(compile(open(os.path.join(sys.argv[1], "cross-check.py")).read(), "cross-check.py", "exec"), {"__name__": "__main__"})
summary = json.loads(sys.stdout.getvalue())
sys.stdout = out
assert open(summary["report"]).read() == "THE REPORT", summary
assert (summary["holds"], summary["refuted"], summary["disputed"]) == (1, 1, 1), summary
assert summary["failed_angles"] == ["broken"], summary
skeptics = [p for p in seen if "Try to prove" in p["prompt"]]
assert len(skeptics) == 6 and all(p["model"] == "small" for p in skeptics), skeptics
judge = seen[-1]["prompt"]
assert '"status": "disputed"' in judge and '["broken"]' in judge, judge
"#;
        run_sdk_script_with(body, &[("cross-check.py", script)]).await;
    }

    /// An engine that is gone, came back as a new run, or no longer
    /// answers ends the call with an error.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_workflow_notices_an_engine_that_stopped_during_a_call() {
        run_sdk_script(
            r#"
def after(secs, what):
    threading.Timer(secs, what).start()

engine = Engine(lambda params: None)
client = connect()
after(0.5, engine.stop)
assert "engine stopped" in refused(client), "stopped"

engine = Engine(lambda params: None)
client = connect()
def restart():
    engine.stop()
    Engine(lambda params: "ok")
after(0.5, restart)
assert "engine stopped" in refused(client), "restarted"
# The new run takes the next call.
assert tools.call("Agent", _client=client) == "ok"

engine = Engine(lambda params: None)
client = connect()
engine.pong = False
assert "engine stopped" in refused(client), "silent"
"#,
        )
        .await;
    }

    /// The SDK does not speak the Windows engine's named pipe; it says so.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_workflow_on_windows_is_told_it_cannot_call_tools() {
        run_sdk_script(
            r#"
os.name = "nt"
try: Client(session_key="s", workspace="").connect()
except DaemonError as e: assert "not supported on Windows" in str(e), e
else: raise AssertionError("connected")
"#,
        )
        .await;
    }

    #[test]
    fn caps_match_their_stated_sizes() {
        assert_eq!(OUTPUT_CAP_BYTES % 1024, 0);
        assert!(
            TRUNCATION_MARKER.contains(&format!("last {} KiB", OUTPUT_CAP_BYTES / 1024)),
            "{TRUNCATION_MARKER}"
        );
        assert_eq!(WORKFLOWS_CATALOG_MAX_BYTES, 8 * 1024);
    }

    /// The catalog renders into the `workflows` prompt section.
    #[test]
    fn catalog_provider_renders_the_workflows_section() {
        use crate::tools::prompt_sections::PromptSectionProvider;
        let handler = WorkspaceWorkflowsPromptHandler::default();
        assert_eq!(handler.section(), "workflows");
        assert_eq!(handler.priority(), WORKFLOW_CATALOG_HOOK_PRIORITY);
    }

    #[test]
    fn workflows_catalog_truncates_at_byte_cap() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("workflows");
        std::fs::create_dir(&dir).unwrap();
        // ~200 workflows × ~90 bytes each — well over the 8 KB cap.
        for i in 0..200 {
            std::fs::write(
                dir.join(format!("wf-{i:03}.py")),
                "\"\"\"A workflow description long enough to fill the catalog quickly.\"\"\"\n",
            )
            .unwrap();
        }
        let ws = temp.path().to_string_lossy().to_string();
        let out = scan_workflows_dir(&dir, &ws);
        assert!(
            out.len() <= WORKFLOWS_CATALOG_MAX_BYTES,
            "len: {}",
            out.len()
        );
        assert!(out.contains("(more workflows in "), "got: {out}");
        assert!(out.contains("list the directory to see all"), "got: {out}");
        assert!(
            out.len() > WORKFLOWS_CATALOG_MAX_BYTES - 200,
            "the catalog fills its budget before truncating: {}",
            out.len()
        );
        assert!(out.contains("- wf-000:"), "first entry survives: {out}");
    }

    #[test]
    fn first_docstring_line_variants() {
        assert_eq!(
            first_docstring_line("\"\"\"One line.\"\"\"\n"),
            Some("One line.".to_string())
        );
        assert_eq!(
            first_docstring_line("#!/usr/bin/env python3\n# comment\n\n\"\"\"Real.\"\"\"\n"),
            Some("Real.".to_string())
        );
        assert_eq!(
            first_docstring_line("\"\"\"\nFirst content line.\nMore.\n\"\"\"\n"),
            Some("First content line.".to_string())
        );
        assert_eq!(
            first_docstring_line("'''single quotes'''\n"),
            Some("single quotes".to_string())
        );
        // First statement is not a docstring.
        assert_eq!(first_docstring_line("import os\n"), None);
        // Empty docstring.
        assert_eq!(first_docstring_line("\"\"\"\"\"\"\n"), None);
        assert_eq!(first_docstring_line("\"\"\"\n\n\"\"\"\n"), None);
        assert_eq!(first_docstring_line(""), None);
    }
}
