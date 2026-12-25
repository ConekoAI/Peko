//! `checkAt` on a todo: coming back to what a conversation was promised.
//!
//! The keepalive gives the conversation one turn when the time has passed
//! (`principal::channel_digest::waiting_conversations`), acting for whoever
//! the turn that set it acted for, so a visitor's limits and budget hold.

use chrono::{DateTime, Duration, Utc};
use peko_tools_core::ToolContext;

use super::TodoRuntime;
use crate::tools::builtin::plan::{parse_check_at, CheckAtParam};

/// Most todos of one conversation that may wait for their time at once.
pub(super) const MAX_WAITING: usize = 5;
/// How far ahead a time must be, at least: the keepalive looks every ten
/// minutes.
const MIN_AHEAD_MINUTES: i64 = 10;

pub(super) const CHECK_AT_TEXT: &str = "When to come back to it: a length from now (4h, 2d), a \
date or an RFC 3339 time, at least 10 minutes ahead. This conversation then gets one turn for it, \
and your reply is posted here.";

/// What a call's `checkAt` asks of the todo `task_id` (`None`: a new one),
/// checked against the conversation it is in.
pub(super) async fn asked(
    runtime: &dyn TodoRuntime,
    session: &str,
    task_id: Option<&str>,
    params: &serde_json::Value,
) -> anyhow::Result<CheckAtParam> {
    let asked = parse_check_at(params.get("checkAt"))?;
    let CheckAtParam::At(at) = asked else {
        return Ok(asked);
    };
    if !runtime.is_conversation(session).await {
        anyhow::bail!(
            "checkAt works in a conversation, and this session is none: nobody would read what \
             the turn says. Give a `Plan` step a `checkAt`, or say in your result what to come \
             back to and when"
        );
    }
    let now = Utc::now();
    // A length counted from a moment ago is as long as it was meant to be.
    if at < now + Duration::minutes(MIN_AHEAD_MINUTES) - Duration::seconds(30) {
        anyhow::bail!("checkAt: give a time at least {MIN_AHEAD_MINUTES} minutes ahead");
    }
    let waiting = runtime
        .list_todos(session, None)
        .await?
        .iter()
        .filter(|t| t.waits(now) && Some(t.task_id.as_str()) != task_id)
        .count();
    if waiting >= MAX_WAITING {
        anyhow::bail!(
            "checkAt: {waiting} todos of this conversation already wait for their time, the most \
             there can be. `list` shows them; complete one, or put this on one of them"
        );
    }
    Ok(asked)
}

/// Set it, and keep whom the turn that set it acts for.
pub(super) async fn set(
    runtime: &dyn TodoRuntime,
    session: &str,
    task_id: &str,
    check_at: Option<DateTime<Utc>>,
    ctx: &ToolContext,
) -> anyhow::Result<Option<super::Todo>> {
    if check_at.is_some() {
        runtime.keep_stamp(session, task_id, &ctx.acting_for());
    }
    runtime.set_check_at(session, task_id, check_at).await
}

#[cfg(test)]
mod tests {
    use crate::tools::builtin::tasks::{TaskTool, TestTodoRuntime};
    use peko_tools_core::{Tool, ToolContext};
    use serde_json::{json, Value};

    async fn call(tool: &TaskTool, session: &str, params: Value) -> Result<Value, String> {
        let ctx = ToolContext::for_hook_run("run", "tc", "Task").with_session_id(session);
        tool.execute_with_context(params, &ctx)
            .await
            .map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn a_todo_can_be_come_back_to_within_limits() {
        let tool = TaskTool::new(std::sync::Arc::new(TestTodoRuntime::new()));
        let create = |at: &str| json!({ "action": "create", "subject": "s", "checkAt": at });

        let todo = call(&tool, "dm", create("1d")).await.unwrap();
        assert!(todo["checkAt"].is_string(), "{todo}");
        for soon in ["5m", "2020-01-01"] {
            let said = call(&tool, "dm", create(soon)).await.unwrap_err();
            assert!(said.contains("checkAt"), "{said}");
        }
        let said = call(&tool, "worker", create("1d")).await.unwrap_err();
        assert!(said.contains("`Plan`"), "{said}");

        for _ in 1..super::MAX_WAITING {
            call(&tool, "dm", create("10m")).await.unwrap();
        }
        let said = call(&tool, "dm", create("1d")).await.unwrap_err();
        assert!(said.contains("already wait"), "{said}");
        // Nothing refused was kept, and another conversation has its own.
        let all = call(&tool, "dm", json!({ "action": "list" }))
            .await
            .unwrap();
        assert_eq!(all.as_array().unwrap().len(), super::MAX_WAITING);
        call(&tool, "other", create("1d")).await.unwrap();

        // One of them can move, be cleared, or be done.
        let id = todo["taskId"].clone();
        let update = |more: Value| {
            let mut params = json!({ "action": "update", "taskId": id });
            params
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            params
        };
        let moved = call(&tool, "dm", update(json!({ "checkAt": "3d" })))
            .await
            .unwrap();
        assert_ne!(moved["checkAt"], todo["checkAt"]);
        let done = call(&tool, "dm", update(json!({ "status": "completed" })))
            .await
            .unwrap();
        assert!(done.get("checkAt").is_none(), "{done}");
        call(&tool, "dm", create("1d")).await.unwrap();
    }
}
