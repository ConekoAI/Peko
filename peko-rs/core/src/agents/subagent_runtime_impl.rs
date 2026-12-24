//! Production [`SubagentRuntime`](crate::tools::builtin::messaging::SubagentRuntime) adapter.
//!
//! Bridges `crate::tools::builtin::messaging::AgentTool` to the root-side
//! [`SubagentExecutor`]. The tool itself lives in the built-in crate
//! (Phase 10e); the heavy executor stays in root because it is
//! deeply entangled with the async-framework, quota metering,
//! per-principal capability snapshots, and the `SubagentRunView`
//! projection.
//!
//! Per the Phase 10 plan rule ("Built-ins must not import daemon
//! state"), the built-in crate does NOT know about `SubagentExecutor`
//! directly. It speaks to the [`SubagentRuntime`] port,
//! and this adapter wires each call to the right executor entry
//! point:
//!
//! | Port method                                | Executor entry point                                                                                              |
//! |--------------------------------------------|-------------------------------------------------------------------------------------------------------------------|
//! | [`resolve_agent_config`]                   | workspace `<ws>/roles/<n>/ROLE.md` (dir) or `<ws>/roles/<n>.md` (flat). Workspace is required: the global TOML fallback (`{PEKO_HOME}/agents/<n>/config.toml`) was retired in Sprint 8 Commit 2 |
//! | [`audit_spawn`]                            | `observability.audit("SubagentSpawn", ...)` — no-op when no hub is attached                                        |
//! | [`execute_and_wait`]                       | `SubagentExecutor::execute_and_wait` — returns the projected `SubagentRunView`                                     |
//! | [`compact_and_execute`]                    | `SubagentExecutor::compact_and_execute` — compacts the target now and continues it with the prompt in one run        |
//!
//! Principal-id and principal-name accessors are pulled directly from
//! the executor's stable `principal_id`/`principal_name` getters.
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use crate::agents::subagent_executor::SubagentExecutor;
use crate::tools::builtin::messaging::{
    SpawnAuditEvent, SpawnRequest, SubagentRunView, SubagentRuntime,
};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Root-side adapter that implements the built-in
/// [`SubagentRuntime`](crate::tools::builtin::messaging::SubagentRuntime)
/// port on top of [`SubagentExecutor`].
///
/// Constructed once per agent (or per principal — the executor is
/// already per-principal) and stored as `Arc<SubagentExecutorRuntime>`
/// in `SharedSubagentRuntime` for the `AgentTool` to consume.
pub struct SubagentExecutorRuntime {
    executor: Arc<SubagentExecutor>,
}

impl SubagentExecutorRuntime {
    /// Build the adapter that wraps `executor`.
    #[must_use]
    pub fn new(executor: Arc<SubagentExecutor>) -> Self {
        Self { executor }
    }

    /// Expose the wrapped executor for callers that still need the
    /// legacy `Arc<SubagentExecutor>` (e.g. async-task registry
    /// consumers). Use sparingly — new code should depend on the
    /// port instead.
    #[must_use]
    pub fn executor(&self) -> &Arc<SubagentExecutor> {
        &self.executor
    }

    /// Resolve a role from the workspace: `roles/<name>/ROLE.md` or
    /// `roles/<name>.md`. `name` is one file name, so no path outside
    /// `roles/` can be read as a role.
    fn resolve_role(name: &str, workspace: &Path) -> anyhow::Result<Arc<AgentPrompt>> {
        let roles_dir = workspace.join("roles");
        let is_file_name = Path::new(name).file_name() == Some(std::ffi::OsStr::new(name));
        let file = [format!("{name}/ROLE.md"), format!("{name}.md")]
            .into_iter()
            .find(|file| is_file_name && roles_dir.join(file).is_file());
        let Some(file) = file else {
            let roles = role_names(&roles_dir);
            let roles = if roles.is_empty() {
                "none".to_string()
            } else {
                roles.join(", ")
            };
            anyhow::bail!("There is no role '{name}'. Roles: {roles}.");
        };
        let prompt = load_agent_prompt(&roles_dir.join(&file))
            .with_context(|| format!("roles/{file} cannot be read"))?;
        Ok(Arc::new(prompt))
    }
}

/// The names `resolve_role` accepts, sorted.
fn role_names(roles_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(roles_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            if entry.path().join("ROLE.md").is_file() {
                Some(name)
            } else {
                name.strip_suffix(".md").map(str::to_string)
            }
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

#[async_trait]
impl SubagentRuntime for SubagentExecutorRuntime {
    async fn resolve_agent_config(
        &self,
        name: &str,
        workspace: Option<&Path>,
        // Phase 1: forwarded into the returned `AgentConfig` via
        // the existing `model_aliases` so the spawn-time override
        // plumbing in `AgentTool` can pick it up. The actual
        // provider override happens in `execute_subagent_task` —
        // `resolve_agent_config` only carries the requested model
        // id for the agent-side `model_aliases` resolution.
        _model_override: Option<&str>,
    ) -> anyhow::Result<Arc<AgentPrompt>> {
        let workspace = workspace
            .ok_or_else(|| anyhow::anyhow!("This run has no workspace, so it has no roles."))?;
        Self::resolve_role(name, workspace)
    }

    async fn audit_spawn(&self, event: SpawnAuditEvent) {
        let Some(obs) = self.executor.observability() else {
            return;
        };

        let details = serde_json::json!({
            "agent": event.agent,
            "principal_id": event.principal_id,
            "principal_name": event.principal_name,
            "parent_session_key": event.parent_session_key,
            "model_id": event.model_id,
            // Phase 3 of `feature/multi-model-subagents` — the
            // conservative spawn-time cost estimate. `None` when
            // no `cost_per_call_max` is configured (so no
            // pre-flight ran) or the model has no pricing hint
            // (local / unpriced model — cost is `0.0` by
            // convention). Surface in `peko audit tail` so
            // operators can see what the parent's spawn-time
            // estimator saw.
            "cost_estimate_usd": event.cost_estimate_usd,
        });

        if let Err(e) = obs
            .audit("SubagentSpawn", event.principal_name.as_deref(), details)
            .await
        {
            tracing::warn!("Failed to audit subagent spawn: {e}");
        }
    }

    async fn spawn_cost_estimate_usd(&self, model: Option<&str>) -> Option<f64> {
        // The number the pre-flight gate compares. `None` without a
        // `cost_per_call_max`: the audit row says what the gate saw.
        self.executor
            .quota_meter()
            .as_ref()
            .and_then(|m| m.config().cost_per_call_max)?;
        let (estimate, _) = self.executor.projected_call_cost(model).await?;
        Some(estimate)
    }

    async fn session_path(&self, session_id: &str) -> Option<String> {
        self.executor.session_path(session_id).await
    }

    async fn execute_and_wait(&self, request: SpawnRequest) -> anyhow::Result<SubagentRunView> {
        let timeout_seconds = request.timeout_seconds;
        let parent_session_key = request.parent_session_key.clone();
        let prompt = request.prompt.clone();
        let root_config = build_root_execution_config(&request);

        let view = if let Some(ref resume_target) = request.resume_session {
            // Phase 5b: persistent subagents — re-attach to an
            // existing spawned session. All D4 guards (existence,
            // spawn-kind, self/ancestor, subtree, archived, active
            // run) live in `SubagentExecutor::resume_and_execute`.
            self.executor
                .resume_and_wait(
                    &prompt,
                    resume_target,
                    &parent_session_key,
                    root_config,
                    timeout_seconds,
                    request.parent_cancel,
                )
                .await?
        } else {
            // B4 cleanup: `validate_context_parent` is now a thin
            // `resolve_reference` wrapper — the deeper subtree check
            // (caller.is_base / privileged / in_subtree) was
            // unreachable in production (producer always passes the
            // caller's own key). We still route the LLM-facing
            // reference through it so caller-relative slugs / raw ids
            // are refused via `resolve_reference` before the resolved
            // id reaches the executor.
            let parent_session_key = if let Some(ref caller) = request.caller_session_key {
                self.executor
                    .validate_context_parent(&parent_session_key, caller)
                    .await?
            } else {
                parent_session_key
            };
            self.executor
                .execute_and_wait(
                    &prompt,
                    &parent_session_key,
                    root_config,
                    timeout_seconds,
                    request.parent_cancel,
                )
                .await?
        };

        // Translate the root's `SubagentRunView` to the built-in's.
        Ok(view)
    }

    /// `Agent` tool `action = "compact"` (2026-09-05 — replaces the
    /// retired flag-and-defer `request_compaction`): start a
    /// continuation run on the target right away; the run
    /// force-compacts first (run-scoped flag), then processes
    /// `prompt`. Returns the run's view like `execute_and_wait`.
    async fn compact_and_execute(
        &self,
        target: &str,
        prompt: &str,
        caller_session_key: &str,
        acting_for: Option<peko_tools_core::ActingFor>,
        parent_cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> anyhow::Result<SubagentRunView> {
        let root_config = crate::agents::subagent_executor::ExecutionConfig {
            force_compact: true,
            // Agent tool runs have no time limit.
            timeout_seconds: 0,
            acting_for,
            ..Default::default()
        };
        let view = self
            .executor
            .compact_and_execute(
                target,
                prompt,
                caller_session_key,
                root_config,
                parent_cancel,
            )
            .await?;
        Ok(view)
    }

    /// `Agent` tool `action = "branch"` (ADR-053): copy a session's
    /// live context into a fresh (or repointed) session and run the
    /// prompt there. Returns the run's view like `execute_and_wait`.
    async fn branch_and_execute(
        &self,
        source: Option<&str>,
        target: &str,
        prompt: &str,
        overwrite: bool,
        page_limit: Option<u32>,
        model: Option<String>,
        caller_session_key: &str,
        acting_for: Option<peko_tools_core::ActingFor>,
        parent_cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> anyhow::Result<SubagentRunView> {
        let root_config = crate::agents::subagent_executor::ExecutionConfig {
            page_limit,
            model_override: model,
            // Agent tool runs have no time limit.
            timeout_seconds: 0,
            acting_for,
            ..Default::default()
        };
        let view = self
            .executor
            .branch_and_execute(
                source,
                target,
                prompt,
                caller_session_key,
                overwrite,
                root_config,
                parent_cancel,
            )
            .await?;
        Ok(view)
    }

    fn principal_id(&self) -> String {
        self.executor.principal_id().0.clone()
    }
    fn principal_name(&self) -> Option<String> {
        self.executor.principal_name().map(str::to_owned)
    }

    /// B8a.3: explicit override. The trait previously defaulted to
    /// `None` and the production adapter silently inherited it; on
    /// the `Tool::execute` (no `ToolContext`) path the tool now
    /// surfaces a `None` here rather than reaching for the trait
    /// default. The `ToolContext`-preferred path in
    /// `agent.rs:659` continues to work unchanged.
    fn session_id(&self) -> Option<String> {
        None
    }

    fn workspace(&self) -> Option<&Path> {
        // Forward the principal's bound workspace (set via
        // `SubagentExecutor::with_principal_workspace`) so the
        // built-in `AgentTool` resolves `<workspace>/roles/<name>/`
        // before falling back to the global layout. Sprint 7
        // collapsed the tool's own `workspace` field onto the
        // runtime port — this accessor is the canonical owner.
        self.executor.principal_workspace()
    }
}

/// Translate a built-in [`SpawnRequest`] into the root-side
/// `agents::subagent_executor::ExecutionConfig` shared by the spawn
/// and resume branches of `execute_and_wait`.
///
/// The fields (timeout, model_override, …) project verbatim.
///
/// ADR-052 D3: the resolved role body (`request.subagent_config.body`)
/// rides `role_prompt` so the spawned child runs the named agent's
/// own persona instead of the parent's `AgentConfig` verbatim. An
/// empty/whitespace body maps to `None` (inherit the parent persona)
/// rather than overriding the child's system prompt with blank text.
fn build_root_execution_config(
    request: &SpawnRequest,
) -> crate::agents::subagent_executor::ExecutionConfig {
    // Phase 1: the parent-driven model id (if any). Caller puts
    // it on `ExecutionConfig.model_override`; we lift it onto the
    // root-side `ExecutionConfig` and clear it from the source so
    // the built-in shape stays single-source. When `request.model`
    // is `Some`, it wins — the parent picked it directly.
    let model_override = request
        .model
        .clone()
        .or_else(|| request.config.model_override.clone());
    let role_prompt = {
        let body = request.subagent_config.body.clone();
        (!body.trim().is_empty()).then_some(body)
    };

    crate::agents::subagent_executor::ExecutionConfig {
        timeout_seconds: request.config.timeout_seconds,
        model_override,
        page_limit: request.config.page_limit,
        title: request.config.title.clone(),
        // Agent tool `name` → the child session's slug (stamped by
        // `spawn_and_execute`; ignored on the resume path).
        slug: request.name.clone(),
        // Phase 2 (standing named children): threaded so the
        // attach-by-name branch can check the requested agent
        // template against the standing child's `[children]`
        // declaration.
        agent: Some(request.agent.clone()),
        // Spawn/resume never force-compact; that flag is armed by
        // the compact action's own adapter path below.
        force_compact: false,
        media: Vec::new(),
        final_text_unposted: false,
        // Agent-tool spawns are delegated tasks, not peer
        // conversations — keep the subagent task framing.
        conversation: false,
        conversation_channel: None,
        acting_for: request.config.acting_for.clone(),
        role_prompt,
    }
}

// ─── Agent-prompt parsing (inlined to keep `agents/` free of `principal/` import) ─
//
// The workspace boundary rule "src/agents/ must NOT import from
// src/principal/" forbids this module from calling
// `crate::principal::agent_prompt::load_agent_prompt`. The
// implementation below is a self-contained copy of that parser
// (frontmatter + body). Keep the two implementations in sync; a
// future phase will lift agent-prompt parsing into a shared module.

// A thin Markdown prompt file with an optional YAML frontmatter.
//
// Sprint 8 Commit 4: `pub` so the `SubagentRuntime` port trait
// (defined in `tools/builtin/messaging/subagent_runtime.rs`) can
// name `Arc<AgentPrompt>` as the resolved-config return type. The
// canonical `principal::agent_prompt::AgentPrompt` retains the
// same field shape — when the F-series lift lands, both call sites
// collapse onto one definition.
#[derive(Debug, Clone)]
pub struct AgentPrompt {
    pub name: String,
    pub path: PathBuf,
    pub frontmatter: AgentPromptFrontmatter,
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentPromptFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub color: Option<String>,
}

fn load_agent_prompt(path: &PathBuf) -> anyhow::Result<AgentPrompt> {
    let content = std::fs::read_to_string(path)?;
    let file_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "agent".to_string());

    Ok(parse_agent_prompt(file_stem, path.clone(), &content))
}

fn parse_agent_prompt(
    name: impl Into<String>,
    path: impl Into<PathBuf>,
    content: &str,
) -> AgentPrompt {
    let name = name.into();
    let path = path.into();
    let (frontmatter, body) = parse_frontmatter(content);

    AgentPrompt {
        name: frontmatter.name.clone().unwrap_or(name),
        path,
        frontmatter,
        body,
    }
}

fn parse_frontmatter(content: &str) -> (AgentPromptFrontmatter, String) {
    let trimmed = content.trim_start();
    if !trimmed.starts_with("---") {
        return (AgentPromptFrontmatter::default(), content.to_string());
    }

    let after_first = &trimmed[3..];
    if let Some(end_idx) = after_first.find("\n---") {
        let fm_text = &after_first[..end_idx];
        let body_start = end_idx + 4;
        let body = after_first[body_start..].trim_start().to_string();

        match serde_yaml::from_str::<AgentPromptFrontmatter>(fm_text) {
            Ok(fm) => return (fm, body),
            Err(_) => return (AgentPromptFrontmatter::default(), content.to_string()),
        }
    }

    (AgentPromptFrontmatter::default(), content.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_request_with_body(body: &str) -> SpawnRequest {
        SpawnRequest {
            prompt: "review the diff".to_string(),
            agent: "reviewer".to_string(),
            parent_session_key: "parent-session".to_string(),
            config: crate::tools::builtin::messaging::dto::ExecutionConfig::default(),
            timeout_seconds: 300,
            parent_cancel: None,
            subagent_config: Arc::new(AgentPrompt {
                name: "reviewer".to_string(),
                path: PathBuf::from("/ws/agents/reviewer.md"),
                frontmatter: AgentPromptFrontmatter::default(),
                body: body.to_string(),
            }),
            model: None,
            resume_session: None,
            caller_session_key: None,
            name: Some("reviewer".to_string()),
        }
    }

    /// ADR-052 D3: the adapter forwards the resolved role body into
    /// the root `ExecutionConfig.role_prompt` so the spawned child
    /// runs the named agent's persona, not the parent's.
    #[test]
    fn root_config_forwards_role_body() {
        let request = spawn_request_with_body("You are a code reviewer.");
        let root = build_root_execution_config(&request);
        assert_eq!(
            root.role_prompt.as_deref(),
            Some("You are a code reviewer.")
        );
        // The same config serves both spawn and resume; the framing
        // flags stay as before.
        assert!(!root.conversation);
        assert!(!root.force_compact);
        assert_eq!(root.agent.as_deref(), Some("reviewer"));
        assert_eq!(root.slug.as_deref(), Some("reviewer"));
    }

    /// ADR-052 D3: an empty/whitespace role body must NOT blank the
    /// child's system prompt — it maps to `None` (inherit the parent
    /// persona, the pre-D3 behavior).
    #[test]
    fn root_config_empty_role_body_falls_back_to_none() {
        let request = spawn_request_with_body("   \n  ");
        let root = build_root_execution_config(&request);
        assert!(root.role_prompt.is_none());
    }

    /// An unknown role is refused with the roles there are, and a name
    /// that is not one file name reads nothing outside `roles/`.
    #[test]
    fn an_unknown_role_is_refused_with_the_roles_there_are() {
        let workspace = tempfile::tempdir().unwrap();
        let roles = workspace.path().join("roles");
        std::fs::create_dir_all(roles.join("reviewer")).unwrap();
        std::fs::create_dir_all(roles.join("assets")).unwrap();
        std::fs::create_dir_all(workspace.path().join("kb")).unwrap();
        std::fs::write(roles.join("worker.md"), "You work.").unwrap();
        std::fs::write(roles.join("reviewer/ROLE.md"), "You review.").unwrap();
        std::fs::write(workspace.path().join("kb/MEMORY.md"), "private").unwrap();
        let resolve = |name: &str| SubagentExecutorRuntime::resolve_role(name, workspace.path());

        for name in ["worker", "reviewer"] {
            assert!(resolve(name).unwrap().body.starts_with("You "), "{name}");
        }
        for name in ["reviewr", "../kb/MEMORY", "..", "worker/"] {
            assert_eq!(
                resolve(name).unwrap_err().to_string(),
                format!("There is no role '{name}'. Roles: reviewer, worker.")
            );
        }

        std::fs::write(roles.join("broken.md"), [0xff, 0xfe, 0xff]).unwrap();
        let error = format!("{:#}", resolve("broken").unwrap_err());
        assert!(
            error.starts_with("roles/broken.md cannot be read: "),
            "{error}"
        );
    }
}
