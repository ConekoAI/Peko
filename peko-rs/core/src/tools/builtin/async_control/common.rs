//! Shared helpers for the Async* family of tools.
//!
//! These helpers encapsulate response building and tail-lines
//! truncation so each standalone tool (`Async action spawn`, `Async action output`,
//! `Async action stop`, `Async action status`, `Async action list`) stays small and focused.
//!
//! `AsyncTaskHelper` was previously imported from the framework host
//! (`AsyncTaskRegistry`). The framework host now adapts any
//! `AsyncRuntime` to a simple `runtime()` projection, so the helper
//! here just wraps a shared `Arc<dyn AsyncRuntime>` and exposes the
//! same shape. Legacy registry-bound helpers moved out — the helper
//! is purely runtime-facing now.

use peko_tools_core::ActingFor;
use serde_json::json;

use crate::tools::builtin::async_control::{CancelResult, SharedAsyncRuntime, TaskView};

/// Helper for async task operations that speak to an `AsyncRuntime` port.
///
/// Where the pre-Phase-10c helper held an `Option<SharedAsyncTaskRegistry>`
/// to support both registry-bound and cross-registry-global modes, the
/// helper now just holds an `AsyncRuntime` — `list_tasks`, `lookup_task`,
/// and `cancel_task` are 1:1 with the trait. The "global" vs "with
/// registry" constructor distinction collapses to "always per-runtime".
#[derive(Clone)]
pub struct AsyncTaskHelper {
    runtime: SharedAsyncRuntime,
}

impl AsyncTaskHelper {
    /// Create a helper bound to a specific async runtime.
    #[must_use]
    pub fn new(runtime: SharedAsyncRuntime) -> Self {
        Self { runtime }
    }

    /// Look up a task by ID.
    pub async fn lookup_task(&self, task_id: &str, caller: &ActingFor) -> Option<TaskView> {
        self.runtime.lookup(task_id, caller).await
    }

    /// List tasks with optional status/tool filters.
    pub async fn list_tasks(
        &self,
        status_filter: Option<&str>,
        tool_filter: Option<&str>,
        caller: &ActingFor,
    ) -> Vec<TaskView> {
        self.runtime.list(status_filter, tool_filter, caller).await
    }

    /// Cancel a task by ID.
    pub async fn cancel_task(&self, task_id: &str, caller: &ActingFor) -> CancelResult {
        self.runtime.cancel(task_id, caller).await
    }

    /// Borrow the underlying runtime handle.
    ///
    /// `Async action output` calls this for blocking reads. Most callers don't
    /// need to escape the helper — prefer `lookup_task` / `list_tasks` /
    /// `cancel_task` when applicable.
    #[must_use]
    pub fn runtime_handle(&self) -> &SharedAsyncRuntime {
        &self.runtime
    }
}

/// Build a JSON response for a task status query.
#[must_use]
pub fn build_status_response(task: &TaskView) -> serde_json::Value {
    let mut base = json!({
        "task_id": task.task_id,
        "tool_name": task.tool_name,
        "status": task.status,
        "is_terminal": task.is_terminal(),
        "created_at": task.created_at.to_rfc3339(),
        "label": task.label,
    });

    if let Some(completed_at) = task.completed_at {
        base["completed_at"] = json!(completed_at.to_rfc3339());
    }
    if let Some(ref error) = task.error {
        base["error"] = json!(error);
    }
    if let Some(duration) = task.duration() {
        base["elapsed_seconds"] = json!(duration.num_seconds());
    }

    base
}

/// Build a JSON response for a task list query.
#[must_use]
pub fn build_list_response(tasks: Vec<TaskView>) -> serde_json::Value {
    let active_count = tasks.iter().filter(|t| !t.is_terminal()).count();

    let task_jsons: Vec<_> = tasks
        .into_iter()
        .map(|t| {
            json!({
                "task_id": t.task_id,
                "tool_name": t.tool_name,
                "status": t.status,
                "is_terminal": t.is_terminal(),
                "created_at": t.created_at.to_rfc3339(),
                "label": t.label,
            })
        })
        .collect();

    json!({
        "total": task_jsons.len(),
        "active": active_count,
        "tasks": task_jsons
    })
}

/// The error for a task id the calling run has no task under. A task out
/// of its reach, another peko's or another conversation's, reads the same.
#[must_use]
pub fn no_such_task(task_id: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "No background task '{task_id}'. Async `list` shows those you can reach; a finished \
         one is kept for a while, and none survive an engine restart."
    )
}

/// Build a JSON response for a task cancellation.
///
/// `Async action stop` uses a three-way result shape:
/// - `Success` — the task was running and is now cancelled
/// - `AlreadyTerminal` — the task was already in a terminal state; the
///   call is *successful* (the task can't be cancelled, but it didn't
///   need to be), and `already_terminal: true` tells the LLM it was a
///   no-op rather than a real cancellation
/// - `NotFound` — an error: the run reaches no task with that id
///
/// Keeping `success: true` for the already-terminal case is the
/// Claude-Code `TaskStop` shape and avoids the trap where a model
/// sees `success: false` and concludes the cancellation failed
/// when in fact the task was already done.
pub fn build_cancel_response(
    result: CancelResult,
    task_id: &str,
) -> anyhow::Result<serde_json::Value> {
    Ok(match result {
        CancelResult::Success { previous } => json!({
            "success": true,
            "task_id": task_id,
            "previous_status": previous,
            "already_terminal": false,
            "message": "Task cancelled",
        }),
        CancelResult::AlreadyTerminal { previous } => json!({
            "success": true,
            "task_id": task_id,
            "previous_status": previous,
            "already_terminal": true,
            "message": format!("Task already terminal: {previous}"),
        }),
        CancelResult::NotFound => return Err(no_such_task(task_id)),
    })
}

/// Build a JSON response for a task output query.
#[must_use]
pub fn build_output_response(task: &TaskView, tail_lines: u64) -> serde_json::Value {
    let mut base = json!({
        "task_id": task.task_id,
        "status": task.status,
        "is_terminal": task.is_terminal(),
    });
    if let Some(ref result) = task.result {
        base["result"] = apply_tail_lines(result, tail_lines);
    }
    if let Some(ref error) = task.error {
        base["error"] = json!(error);
    }
    if let Some(partial) = task.partial_output.as_deref() {
        base["partial_output"] = json!(last_lines(partial, tail_lines));
    }
    if let Some(completed_at) = task.completed_at {
        base["completed_at"] = json!(completed_at.to_rfc3339());
    }
    if let Some(duration) = task.duration() {
        base["elapsed_seconds"] = json!(duration.num_seconds());
    }
    base
}

/// Apply `tail_lines` filtering to a tool result value.
///
/// A string is cut, and so is each string field of an object, whatever the
/// tool calls it (`stdout`, `content`, `output`). Other shapes pass through
/// unchanged.
#[must_use]
pub fn apply_tail_lines(result: &serde_json::Value, tail_lines: u64) -> serde_json::Value {
    if tail_lines == 0 {
        return result.clone();
    }
    let mut result = result.clone();
    if let Some(s) = result.as_str() {
        return json!(last_lines(s, tail_lines));
    }
    for field in result.as_object_mut().into_iter().flatten() {
        if let (_, serde_json::Value::String(text)) = field {
            *text = last_lines(text, tail_lines);
        }
    }
    result
}

/// The last `n` lines of `text`; all of it when `n` is 0.
fn last_lines(text: &str, n: u64) -> String {
    let lines: Vec<&str> = text.lines().collect();
    match usize::try_from(n) {
        Ok(n) if n > 0 && n < lines.len() => lines[lines.len() - n..].join("\n"),
        _ => text.to_string(),
    }
}
