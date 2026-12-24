//! Tool executor for the agentic loop
//!
//! Encapsulates tool execution via [`ToolFunnel`], including:
//! - Workspace and agent context resolution
//! - Tool execution via `peko_engine::funnel::execute_tool_via_core_with_invocation`
//! - Session recording of tool results (via [`SessionView`])
//! - Event emission (ToolEnd)
//! - Duration tracking
//!
//! Phase 9b.N.3 lift: previously this module lived at
//! `src/engine/tool_executor.rs` and depended on root-only types
//! (`ToolingRuntime`, `Arc<RwLock<Session>>`). The lift introduces two
//! trait ports so the executor no longer needs those root-only types:
//!
//! - [`ToolFunnel`] (peko-extension-host) — abstracts the engine-facing
//!   surface of `ToolingRuntime` (gate probe, PreToolUse/PostToolUse
//!   hook firing, F37 funnel).
//! - [`SessionView`] (this crate) — abstracts the single write path
//!   the executor needs (`add_tool_result`) against the session.
//!
//! Root's [`crate::session::Session`] impl lives in
//! `src/engine/session_view_compat.rs` (orphan rule).

use crate::events::AgenticEvent;
use crate::parallel_gate::ParallelGate;
use crate::tooling::ToolingSeam;
use crate::SessionView;
use anyhow::Result;
use peko_message::ContentBlock;
use peko_message::LlmMessage;
use tracing::{info, warn};

/// Built-in tools whose results may carry a media file for the model.
pub const MEDIA_TOOLS: &[&str] = &["Read", "Browser", "Computer"];

/// Result of executing a single tool call.
#[derive(Debug, Clone)]
pub struct ToolExecutionResult {
    /// The tool result message to append to the conversation.
    pub message: LlmMessage,
    /// Whether execution succeeded.
    pub success: bool,
    /// A media file the tool's output points at (ADR-088), for the loop
    /// to attach when the model takes it.
    pub media: Option<crate::media::ToolMedia>,
}

/// Executes tool calls within the agentic loop.
///
/// Owns the [`ParallelGate`] that serializes non-parallelizable tool
/// dispatches against every other running tool (F33, audit section 3
/// row 3). The loop instantiates one executor per agent and shares it
/// across the try_join_all fan-out so all parallel calls share the
/// same gate.
#[derive(Clone)]
pub struct ToolExecutor {
    parallel_gate: ParallelGate,
    /// P2: per-run identical-failure circuit breaker state. The loop
    /// creates one executor per run, so counts are turn-scoped.
    breaker: std::sync::Arc<IdenticalFailureBreaker>,
}

/// P2 (2026-08-07 field test): identical-failure circuit breaker.
///
/// Counts consecutive failures per (tool, canonical args) within a single
/// run. After [`MAX_IDENTICAL_FAILURES`] identical failures the executor
/// refuses to dispatch the same call again: each retry costs a full
/// history replay (a failing `Cron` loop burned 68k input tokens in one
/// turn during the field test). A call that succeeds may have changed what
/// the others depend on, so it clears every count.
const MAX_IDENTICAL_FAILURES: u8 = 2;

#[derive(Debug, Default)]
pub(crate) struct IdenticalFailureBreaker {
    /// Failures so far and the last error, by call.
    failed: std::sync::Mutex<std::collections::HashMap<String, (u8, String)>>,
}

impl IdenticalFailureBreaker {
    fn key(name: &str, arguments: &serde_json::Value) -> String {
        format!("{name}:{arguments}")
    }

    /// Returns the refusal message when this call has already failed
    /// [`MAX_IDENTICAL_FAILURES`] times with identical arguments.
    fn refusal(&self, name: &str, arguments: &serde_json::Value) -> Option<String> {
        let failed = self.failed.lock().expect("breaker mutex poisoned");
        let (times, error) = failed.get(&Self::key(name, arguments))?;
        (*times >= MAX_IDENTICAL_FAILURES).then(|| {
            format!(
                "Error: not run: this exact {name} call has already failed {times} times with \
                 nothing succeeding in between. Last error: {}\nChange the call, or do \
                 something that changes the outcome first.",
                error.strip_prefix("Error: ").unwrap_or(error)
            )
        })
    }

    /// Record a call that ran and failed with `error`, or succeeded.
    fn record(&self, name: &str, arguments: &serde_json::Value, error: Option<&str>) {
        let mut failed = self.failed.lock().expect("breaker mutex poisoned");
        match error {
            None => failed.clear(),
            Some(error) => {
                let entry = failed.entry(Self::key(name, arguments)).or_default();
                *entry = (entry.0 + 1, error.to_string());
            }
        }
    }
}

impl Default for ToolExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolExecutor {
    /// Create a new `ToolExecutor` with a fresh [`ParallelGate`].
    /// Use this in tests and for one-shot invocations.
    #[must_use]
    pub fn new() -> Self {
        Self {
            parallel_gate: ParallelGate::new(),
            breaker: std::sync::Arc::new(IdenticalFailureBreaker::default()),
        }
    }

    /// Create a new `ToolExecutor` that shares the supplied
    /// [`ParallelGate`]. Used by `AgenticLoop` to ensure every fan-out
    /// in the same loop iteration shares the same gate.
    #[must_use]
    pub fn with_gate(parallel_gate: ParallelGate) -> Self {
        Self {
            parallel_gate,
            breaker: std::sync::Arc::new(IdenticalFailureBreaker::default()),
        }
    }

    /// Borrow the underlying gate (used by tests; production code
    /// shouldn't need this).
    #[must_use]
    pub fn parallel_gate(&self) -> &ParallelGate {
        &self.parallel_gate
    }
    /// Execute a single tool call.
    ///
    /// # Arguments
    /// * `tool_call` - The `ContentBlock::ToolCall` to execute
    /// * `tool_funnel` - The host funnel for tool dispatch (F37 +
    ///   F31x hook firing + F33 gate probe). Implemented on root's
    ///   `ToolingRuntime` via `src/engine/extension_core_funnel_compat.rs`.
    /// * `agent_id` - The executing agent DID (context and audit attribution)
    /// * `agent_workspace` - The agent's configured workspace
    /// * `session` - Session sink for recording tool results
    ///   (via [`SessionView`]).
    /// * `session_id` - The session id, supplied by the caller.
    /// * `run_id` - The current run ID (for events)
    /// * `acting_for` - The run's stamp (ADR-078), forwarded to the
    ///   dispatcher, which enforces the trust floor and audits it.
    /// * `principal_id` - Principal scope for extension-scoped tool state.
    /// * `principal_name` - Human-readable Principal name for Principal-scoped
    ///   tools (e.g. cron).
    /// * `cancel` - Soft-interrupt `CancellationToken` (PR #128). Bridged
    ///   inside `execute_tool_via_core_with_invocation` into the tool
    ///   layer's `AbortSignal` so the trait-default `is_aborted()`
    ///   check works in production.
    /// * `on_event` - Event callback
    ///
    /// Returns the tool result message and success flag.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute(
        &self,
        tool_call: &ContentBlock,
        tool_funnel: &dyn ToolingSeam,
        agent_id: &str,
        agent_workspace: Option<&std::path::PathBuf>,
        session: &dyn SessionView,
        session_id: &str,
        run_id: &str,
        acting_for: Option<&peko_tools_core::ActingFor>,
        principal_id: &str,
        principal_name: &str,
        cancel: Option<tokio_util::sync::CancellationToken>,
        on_event: &(dyn Fn(AgenticEvent) + Send + Sync),
    ) -> Result<ToolExecutionResult> {
        let (id, name, arguments) = match tool_call {
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => (id, name, arguments),
            _ => {
                return Err(anyhow::anyhow!(
                    "ToolExecutor::execute called with non-ToolCall content block"
                ));
            }
        };

        info!("Executing tool: {} (id: {})", name, id);

        let start_time = std::time::Instant::now();

        // P2: refuse the 3rd+ identical failing call BEFORE any
        // dispatch — no hooks, no gate admission, no tool run.
        if let Some(refusal) = self.breaker.refusal(name, arguments) {
            warn!(
                "Tool '{}' short-circuited by the identical-failure breaker",
                name
            );
            session.add_tool_result(id, name, &refusal, true).await?;
            on_event(AgenticEvent::ToolEnd {
                run_id: run_id.to_string(),
                tool_id: id.clone(),
                result: serde_json::Value::String(refusal.clone()),
                success: false,
                duration_ms: 0,
            });
            let message = LlmMessage::tool_result(id.clone(), name.clone(), refusal, true)
                .with_tool_call_id(id.clone());
            return Ok(ToolExecutionResult {
                message,
                success: false,
                media: None,
            });
        }

        // F33: parallel-execution gate admission. Parallelizable tools
        // take a read-lock (concurrent dispatch OK); non-parallelizable
        // tools (Write, Edit, Bash, cron Create/Delete, task Create/Update)
        // take a write-lock and serialize against every other running
        // tool. The guard is held for the entire dispatch lifecycle —
        // PreToolUse, ToolExecute, PostToolUse, session record — so the
        // tool's atomicity window matches its `parallelizable()` claim.
        //
        // The probe routes through the seam (the root catalog answers
        // from the registered `Tool::parallelizable`). Returns `true`
        // if the tool isn't registered — the dispatch will fail anyway,
        // and admitting without serializing is the right "no-op"
        // fallback.
        let parallel = tool_funnel
            .is_parallelizable(name, &peko_subject::PrincipalId(principal_id.to_string()))
            .await;
        let _gate_guard = self.parallel_gate.admit(parallel).await;

        let workspace = agent_workspace.map(|p| p.to_string_lossy().to_string());
        let agent_id = agent_id.to_string();
        let session_id_owned = session_id.to_string();

        // F31x: the observe-only PreToolUse hook fires inside the
        // dispatcher (ADR-066 P3), not here.

        let (tool_result_str, tool_result_json, success) =
            match crate::funnel::execute_tool_via_core_with_invocation(
                tool_funnel,
                name,
                arguments.clone(),
                workspace.clone(),
                Some(agent_id.clone()),
                Some(session_id_owned.clone()),
                acting_for.cloned(),
                Some(principal_id.to_string()),
                Some(principal_name.to_string()),
                cancel,
                Some((run_id, id)),
            )
            .await
            {
                Ok((s, v, ok)) => {
                    if ok {
                        info!("Tool '{}' executed successfully via ToolingRuntime", name);
                    }
                    (s, v, ok)
                }
                Err(e) => {
                    warn!("Tool '{}' failed via ToolingRuntime: {}", name, e);
                    let s = format!("Error: {e}");
                    (s.clone(), serde_json::Value::String(s), false)
                }
            };

        // P2: record the outcome for the identical-failure breaker.
        self.breaker.record(
            name,
            arguments,
            (!success).then_some(tool_result_str.as_str()),
        );
        // F31x: PostToolUse fires inside the dispatcher (ADR-066 P3).

        let duration_ms = start_time.elapsed().as_millis() as u64;

        // F32a: propagate `success` into the persisted JSONL record and the
        // next-iteration LLM message so resumed sessions and the in-flight
        // context distinguish a failed dispatch from a successful zero-data
        // return. (Pre-F32a both sites hardcoded `is_error: false` even on
        // a failed tool execution — see audit doc section 3 row 2.)
        let is_error = !success;

        // Persist via SessionView trait port — locks the internal
        // RwLock inside the impl on Arc<RwLock<Session>> in root.
        session
            .add_tool_result(id, name, &tool_result_str, is_error)
            .await?;

        // Only built-ins may point the engine at a file: `Read`, whose
        // path already passed the run's file-access checks (ADR-078), and
        // `Browser` and `Computer`, whose pictures the runtime itself wrote
        // into the peko's local folder (ADR-119, ADR-123). Another tool's
        // output (an MCP server's) has passed no such check.
        let media = (success && MEDIA_TOOLS.contains(&name.as_str()))
            .then(|| crate::media::ToolMedia::from_output(&tool_result_json))
            .flatten();

        on_event(AgenticEvent::ToolEnd {
            run_id: run_id.to_string(),
            tool_id: id.clone(),
            result: tool_result_json,
            success,
            duration_ms,
        });

        let message =
            LlmMessage::tool_result(id.clone(), name.clone(), tool_result_str.clone(), is_error)
                .with_tool_call_id(id.clone());

        Ok(ToolExecutionResult {
            message,
            success,
            media,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::IdenticalFailureBreaker;

    #[test]
    fn breaker_allows_first_two_failures_then_refuses() {
        let b = IdenticalFailureBreaker::default();
        let args = serde_json::json!({"at": "2020-01-01T00:00:00Z"});
        assert!(b.refusal("Cron", &args).is_none());
        b.record("Cron", &args, Some("Error: `at` is in the past"));
        assert!(b.refusal("Cron", &args).is_none());
        b.record("Cron", &args, Some("Error: `at` is in the past"));
        let refusal = b.refusal("Cron", &args).expect("third call refused");
        assert!(refusal.contains("Cron"));
        assert!(refusal.contains("already failed 2 times"));
        assert!(
            refusal.contains("Last error: `at` is in the past\n"),
            "{refusal}"
        );
    }

    /// Whatever succeeded may be what the failing call was waiting for.
    #[test]
    fn any_success_resets_the_counts() {
        let b = IdenticalFailureBreaker::default();
        let read = serde_json::json!({"file_path": "out.json"});
        b.record("Read", &read, Some("Error: no such file"));
        b.record("Read", &read, Some("Error: no such file"));
        assert!(b.refusal("Read", &read).is_some());
        b.record("Bash", &serde_json::json!({"command": "make out"}), None);
        assert!(b.refusal("Read", &read).is_none());
    }

    #[test]
    fn different_args_are_independent() {
        let b = IdenticalFailureBreaker::default();
        let a = serde_json::json!({"x": 1});
        let c = serde_json::json!({"x": 2});
        b.record("Bash", &a, Some("Error: no"));
        b.record("Bash", &a, Some("Error: no"));
        assert!(b.refusal("Bash", &a).is_some());
        assert!(b.refusal("Bash", &c).is_none());
    }

    #[test]
    fn different_tools_are_independent() {
        let b = IdenticalFailureBreaker::default();
        let args = serde_json::json!({});
        b.record("Cron", &args, Some("Error: no"));
        b.record("Cron", &args, Some("Error: no"));
        assert!(b.refusal("Task", &args).is_none());
    }
}
