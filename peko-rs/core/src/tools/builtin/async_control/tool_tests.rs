//! Async action parameters through the production dispatcher and the
//! real `AsyncExecutor` (`ToolHarness`), spawning deterministic stub
//! tools so the tests do not depend on a platform shell.

use crate::tools::builtin::test_harness::ToolHarness;
use async_trait::async_trait;
use peko_tools_core::Tool;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Returns `{"stdout": "1\n2\n…\nN"}` — the shape `tail_lines` trims.
struct Emit;

#[async_trait]
impl Tool for Emit {
    fn name(&self) -> &str {
        "Emit"
    }
    fn description(&self) -> String {
        "test stub: numbered stdout lines".into()
    }
    async fn execute(&self, params: Value) -> anyhow::Result<Value> {
        let n = params["lines"].as_u64().unwrap_or(5);
        let stdout: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
        Ok(json!({"stdout": stdout.join("\n"), "exit_code": 0}))
    }
}

/// Sleeps for `ms` milliseconds, then returns.
struct Sleep;

#[async_trait]
impl Tool for Sleep {
    fn name(&self) -> &str {
        "Sleep"
    }
    fn description(&self) -> String {
        "test stub: sleep".into()
    }
    async fn execute(&self, params: Value) -> anyhow::Result<Value> {
        let ms = params["ms"].as_u64().unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(ms)).await;
        Ok(json!({"slept_ms": ms}))
    }
}

async fn harness() -> ToolHarness {
    let harness = ToolHarness::new().await;
    harness.register(Arc::new(Emit)).await;
    harness.register(Arc::new(Sleep)).await;
    harness
}

async fn spawn(harness: &ToolHarness, extra: Value) -> String {
    let mut params = json!({"action":"spawn"});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    let receipt = harness.call("Async", params).await.ok();
    receipt["task_id"]
        .as_str()
        .expect("receipt task_id")
        .to_string()
}

async fn async_call(harness: &ToolHarness, action: &str, task_id: &str, extra: Value) -> Value {
    let mut params = json!({"action": action, "task_id": task_id});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    harness.call("Async", params).await.ok()
}

/// A name that is no tool's is refused at once, not by a task that fails.
#[tokio::test]
async fn spawn_refuses_a_tool_there_is_none_of() {
    let harness = harness().await;
    for (tool, says) in [
        ("sleep", "there is no tool `sleep`; did you mean `Sleep`?"),
        ("Nope", "there is no tool `Nope`"),
    ] {
        harness
            .call(
                "Async",
                json!({"action":"spawn", "tool": tool, "params": {}}),
            )
            .await
            .err(says);
    }
    let tasks = harness.call("Async", json!({"action":"list"})).await.ok();
    assert_eq!(tasks["total"], 0, "{tasks}");
    // A tool of an MCP server that is down is tried, and the task says how
    // that went.
    let id = spawn(&harness, json!({"tool":"mcp__mail__send", "params": {}})).await;
    let done = async_call(&harness, "output", &id, json!({"block": true})).await;
    assert_eq!(done["status"], "failed", "{done}");
}

/// Bash's own `timeout` ends a command that `Async` started.
#[cfg(unix)]
#[tokio::test]
async fn a_spawned_command_keeps_its_own_timeout() {
    let harness = harness().await;
    let id = spawn(
        &harness,
        json!({"tool":"Bash", "params": {"command":"echo begun; sleep 20", "timeout": 500}}),
    )
    .await;
    let done = async_call(&harness, "output", &id, json!({"block": true})).await;
    assert_eq!(done["status"], "failed", "{done}");
    let error = done["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("timed out after 500 ms") && error.contains("begun"),
        "{done}"
    );
}

#[tokio::test]
async fn output_tails_stdout_and_status_reports_label() {
    let harness = harness().await;
    let id = spawn(
        &harness,
        json!({"tool":"Emit", "params":{"lines":5}, "label":"numbers"}),
    )
    .await;

    let full = async_call(&harness, "output", &id, json!({"block":true})).await;
    assert_eq!(full["is_terminal"], true, "{full}");
    assert_eq!(full["result"]["stdout"], "1\n2\n3\n4\n5");
    assert_eq!(
        full["result"]["exit_code"], 0,
        "non-stdout fields pass through"
    );

    let tail = async_call(&harness, "output", &id, json!({"tail_lines":2})).await;
    assert_eq!(tail["result"]["stdout"], "4\n5");
    let wide = async_call(&harness, "output", &id, json!({"tail_lines":50})).await;
    assert_eq!(
        wide["result"]["stdout"], "1\n2\n3\n4\n5",
        "tail beyond length keeps all"
    );

    let status = async_call(&harness, "status", &id, json!({})).await;
    assert_eq!(status["label"], "numbers");
    assert_eq!(status["tool_name"], "Emit");
    assert_eq!(status["is_terminal"], true);
    assert_eq!(status["status"], "completed");
}

#[tokio::test]
async fn timeout_secs_bounds_the_task_lifetime() {
    let harness = harness().await;
    let id = spawn(
        &harness,
        json!({"tool":"Sleep", "params":{"ms":30000}, "timeout_secs":1}),
    )
    .await;
    let out = async_call(
        &harness,
        "output",
        &id,
        json!({"block":true, "timeout_ms":10000}),
    )
    .await;
    assert_eq!(out["is_terminal"], true, "{out}");
    assert_eq!(out["status"], "timed_out", "{out}");
}

#[tokio::test]
async fn running_tasks_report_partial_output_and_stop_is_idempotent() {
    let harness = harness().await;
    let id = spawn(&harness, json!({"tool":"Sleep", "params":{"ms":30000}})).await;

    let polled = async_call(&harness, "output", &id, json!({})).await;
    assert_eq!(polled["is_terminal"], false, "{polled}");
    assert!(polled["result"].is_null());

    let waited = async_call(
        &harness,
        "output",
        &id,
        json!({"block":true, "timeout_ms":100}),
    )
    .await;
    assert_eq!(
        waited["is_terminal"], false,
        "block honours its timeout: {waited}"
    );

    let stopped = async_call(&harness, "stop", &id, json!({})).await;
    assert_eq!(stopped["success"], true, "{stopped}");
    assert_eq!(stopped["already_terminal"], false);
    let status = async_call(&harness, "status", &id, json!({})).await;
    assert_eq!(status["status"], "cancelled", "{status}");

    let again = async_call(&harness, "stop", &id, json!({})).await;
    assert_eq!(again["success"], true, "{again}");
    assert_eq!(again["already_terminal"], true, "second stop is a no-op");
}

#[tokio::test]
async fn list_filters_by_status_and_tool() {
    let harness = harness().await;
    let done = spawn(&harness, json!({"tool":"Emit", "params":{}})).await;
    async_call(&harness, "output", &done, json!({"block":true})).await;
    let running = spawn(&harness, json!({"tool":"Sleep", "params":{"ms":30000}})).await;

    // `list` also merges the process-wide background registry (background
    // Bash, subagents), which sibling tests populate concurrently. Assert
    // the filter holds for every entry and classifies this test's tasks.
    let list = |filter: Value| {
        let mut params = json!({"action":"list"});
        for (key, value) in filter.as_object().unwrap() {
            params[key] = value.clone();
        }
        harness.call("Async", params)
    };
    let entries = |list: &Value| -> Vec<(String, String, String)> {
        list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["task_id"].as_str().unwrap().to_string(),
                    t["status"].as_str().unwrap().to_string(),
                    t["tool_name"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let has = |rows: &[(String, String, String)], id: &str| rows.iter().any(|r| r.0 == id);

    let completed = entries(&list(json!({"status_filter":"completed"})).await.ok());
    assert!(
        completed.iter().all(|r| r.1 == "completed"),
        "{completed:?}"
    );
    assert!(
        has(&completed, &done) && !has(&completed, &running),
        "{completed:?}"
    );

    let active = entries(&list(json!({"status_filter":"running"})).await.ok());
    assert!(active.iter().all(|r| r.1 == "running"), "{active:?}");
    assert!(has(&active, &running) && !has(&active, &done), "{active:?}");

    let sleeps = entries(&list(json!({"tool_filter":"Sleep"})).await.ok());
    assert!(sleeps.iter().all(|r| r.2 == "Sleep"), "{sleeps:?}");
    assert!(has(&sleeps, &running) && !has(&sleeps, &done), "{sleeps:?}");

    async_call(&harness, "stop", &running, json!({})).await;
}

#[tokio::test]
async fn an_unknown_task_id_is_an_error_that_says_what_to_do() {
    let harness = harness().await;
    for action in ["output", "status", "stop"] {
        let error = no_such_task(&harness, action, "missing").await;
        assert!(
            error.contains("'missing'") && error.contains("Async `list`"),
            "{action}: {error}"
        );
    }
}

/// The error an action gives for a task the caller has none of.
async fn no_such_task(harness: &ToolHarness, action: &str, id: &str) -> String {
    harness
        .call("Async", json!({"action": action, "task_id": id}))
        .await
        .err("No background task")
}

/// `output` and `status` say why a task failed or timed out.
#[tokio::test]
async fn a_failed_tasks_reason_is_readable() {
    let harness = harness().await;
    let failed = spawn(
        &harness,
        json!({"tool":"Read", "params":{"file_path":"no-such-file.txt"}}),
    )
    .await;
    let late = spawn(
        &harness,
        json!({"tool":"Sleep", "params":{"ms":30000}, "timeout_secs":1}),
    )
    .await;
    for (id, status, reason) in [
        (failed, "failed", "no-such-file.txt"),
        (late, "timed_out", "timed out after 1s"),
    ] {
        async_call(&harness, "output", &id, json!({"block":true})).await;
        for action in ["output", "status"] {
            let out = async_call(&harness, action, &id, json!({})).await;
            assert_eq!(out["status"], status, "{out}");
            assert!(out["error"].as_str().unwrap().contains(reason), "{out}");
        }
    }
}

/// Shell commands that print `started`, then idle long enough to be
/// observed and stopped.
fn long_running_command() -> &'static str {
    if cfg!(windows) {
        "Write-Output started; Start-Sleep -Seconds 30"
    } else {
        "echo started; sleep 30"
    }
}

/// Poll `Async output` until the running task's live output contains
/// `needle`.
async fn wait_for_partial_output(harness: &ToolHarness, id: &str, needle: &str) -> Value {
    for _ in 0..100 {
        let out = async_call(harness, "output", id, json!({})).await;
        if out["partial_output"]
            .as_str()
            .is_some_and(|p| p.contains(needle))
        {
            return out;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no live output containing {needle:?} for {id}");
}

/// Bash `run_in_background` and `Async action=spawn tool=Bash` are one
/// path: each registers exactly one task, in the caller principal's
/// executor, with the same ownership and delivery settings.
#[tokio::test]
async fn bash_background_and_async_bash_register_one_task_on_one_path() {
    let harness = harness().await;
    let direct = harness
        .call(
            "Bash",
            json!({"command":"echo direct", "run_in_background":true}),
        )
        .await
        .ok();
    let spawned = harness
        .call(
            "Async",
            json!({"action":"spawn", "tool":"Bash", "params":{"command":"echo spawned"}}),
        )
        .await
        .ok();
    let ids = [
        direct["task_id"].as_str().unwrap().to_string(),
        spawned["task_id"].as_str().unwrap().to_string(),
    ];

    for (id, text) in ids.iter().zip(["direct", "spawned"]) {
        let out = async_call(&harness, "output", id, json!({"block":true})).await;
        assert_eq!(out["status"], "completed", "{out}");
        assert!(
            out["result"]["stdout"].as_str().unwrap().contains(text),
            "{out}"
        );
        let status = async_call(&harness, "status", id, json!({})).await;
        assert_eq!(status["tool_name"], "Bash");
    }
    // Both live in the principal's own registry.
    let registry = harness
        .tooling
        .task_registry_for(&peko_subject::PrincipalId(
            crate::tools::builtin::test_harness::PRINCIPAL.into(),
        ));
    for id in &ids {
        let registry = registry.read().await;
        let entry = registry
            .get(id)
            .unwrap_or_else(|| panic!("{id} not in the principal registry"));
        assert_eq!(
            entry.parent_session_key,
            crate::tools::builtin::test_harness::SESSION
        );
    }
}

/// An Async task body runs inline under the task's own timeout. It used
/// to pass through the foreground timeout, which detached the work and
/// completed the task with a "queued" receipt instead of the result.
#[tokio::test]
async fn async_spawn_runs_past_the_foreground_timeout_and_returns_the_result() {
    let harness = ToolHarness::with_router_timeout(1).await;
    harness.register(Arc::new(Sleep)).await;
    let id = spawn(&harness, json!({"tool":"Sleep", "params":{"ms":2500}})).await;
    // Poll without blocking: a foreground call longer than the 1s router
    // timeout would itself detach.
    let mut out = Value::Null;
    for _ in 0..100 {
        out = async_call(&harness, "output", &id, json!({})).await;
        if out["is_terminal"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(out["status"], "completed", "{out}");
    assert_eq!(out["result"], json!({"slept_ms": 2500}), "{out}");
}

/// Both entrances stream live output while running, and stop kills them.
#[tokio::test]
async fn background_bash_streams_live_output_and_stops_from_either_entrance() {
    let harness = harness().await;
    let direct = harness
        .call(
            "Bash",
            json!({"command": long_running_command(), "run_in_background":true}),
        )
        .await
        .ok();
    let spawned = harness
        .call(
            "Async",
            json!({"action":"spawn", "tool":"Bash", "params":{"command": long_running_command()}}),
        )
        .await
        .ok();
    for receipt in [direct, spawned] {
        let id = receipt["task_id"].as_str().unwrap().to_string();
        let running = wait_for_partial_output(&harness, &id, "started").await;
        assert_eq!(running["is_terminal"], false, "{running}");
        let stopped = async_call(&harness, "stop", &id, json!({})).await;
        assert_eq!(stopped["success"], true, "{stopped}");
        let status = async_call(&harness, "status", &id, json!({})).await;
        assert_eq!(status["status"], "cancelled", "{status}");
    }
}

/// A blocked wait that runs out shows what the command has printed, as a
/// plain read does, and `tail_lines` cuts it as it cuts a result.
#[tokio::test]
async fn output_of_a_running_command_shows_its_last_lines() {
    let harness = harness().await;
    let command = if cfg!(windows) {
        "Write-Output one; Write-Output two; Start-Sleep -Seconds 30"
    } else {
        "echo one; echo two; sleep 30"
    };
    let id = spawn(
        &harness,
        json!({"tool":"Bash", "params":{"command": command}}),
    )
    .await;
    let whole = wait_for_partial_output(&harness, &id, "two").await;
    assert!(whole["partial_output"].as_str().unwrap().contains("one"));
    for wait in [json!({}), json!({"block":true, "timeout_ms":100})] {
        let mut extra = wait;
        extra["tail_lines"] = json!(1);
        let out = async_call(&harness, "output", &id, extra).await;
        assert_eq!(out["is_terminal"], false, "{out}");
        assert_eq!(
            out["partial_output"].as_str().unwrap().trim(),
            "two",
            "{out}"
        );
    }
    async_call(&harness, "stop", &id, json!({})).await;

    let both = json!({"stdout": "1\n2", "stderr": "3\n4", "exit_code": 1});
    assert_eq!(
        super::apply_tail_lines(&both, 1),
        json!({"stdout": "2", "stderr": "4", "exit_code": 1})
    );
}

/// A command that printed more than `output` shows while it runs, and then
/// timed out or was stopped, leaves all of it to read: what the completion
/// message says of a cut result is true.
#[tokio::test]
async fn what_an_unfinished_command_printed_stays_readable() {
    use crate::tools::builtin::test_harness::{PRINCIPAL, SESSION};
    let harness = harness().await;
    let (command, limit) = if cfg!(windows) {
        (
            "1..1000 | ForEach-Object { \"line $_\" }; Start-Sleep -Seconds 60",
            15,
        )
    } else {
        ("seq -f 'line %g' 1 1000; sleep 60", 3)
    };
    let task = |extra: Value| {
        let mut call = json!({"tool":"Bash", "params":{"command": command}});
        for (key, value) in extra.as_object().unwrap() {
            call[key] = value.clone();
        }
        call
    };
    let late = spawn(&harness, task(json!({"timeout_secs": limit}))).await;
    let stopped = spawn(&harness, task(json!({}))).await;
    for id in [&late, &stopped] {
        let running = wait_for_partial_output(&harness, id, "line 1000").await;
        let shown = running["partial_output"].as_str().unwrap();
        assert!(shown.len() <= 4096, "{} bytes while running", shown.len());
    }
    async_call(&harness, "stop", &stopped, json!({})).await;
    async_call(&harness, "output", &late, json!({"block":true})).await;

    let mut printed = String::new();
    for (id, status) in [(&stopped, "cancelled"), (&late, "timed_out")] {
        let out = async_call(&harness, "output", id, json!({})).await;
        assert_eq!(out["status"], status, "{out}");
        printed = out["partial_output"].as_str().unwrap().to_string();
        for line in ["line 1", "line 500", "line 1000"] {
            assert!(
                printed.lines().any(|l| l == line),
                "{status}: {line} is gone"
            );
        }
        let tail = async_call(&harness, "output", id, json!({"tail_lines":1})).await;
        assert_eq!(tail["partial_output"].as_str().unwrap().trim(), "line 1000");
    }

    let executor = harness
        .tooling
        .async_executor_for(
            &peko_subject::PrincipalId(PRINCIPAL.into()),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .await;
    let mut delivered = Vec::new();
    for _ in 0..100 {
        if let Some(inbox) = executor.inbox_registry().peek_inbox(SESSION).await {
            delivered = inbox.drain_all().await;
        }
        if !delivered.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let [peko_session::AsyncInboxItem::Completion(event)] = delivered.as_slice() else {
        panic!("the timed-out task's completion: {delivered:?}");
    };
    assert_eq!(event.result["partial_output"], printed.as_str());
    let message = peko_engine::async_completion::build_async_completion_message(
        std::slice::from_ref(event),
        SESSION,
    );
    let message = format!("{message:?}");
    assert!(
        message.contains(&format!("{late} has the rest")),
        "{message}"
    );
}

/// `tail_lines` cuts the text of any tool's result, not a command's alone.
#[tokio::test]
async fn tail_lines_cuts_what_read_and_grep_return() {
    let harness = harness().await;
    harness.write("four.txt", "one\ntwo\nthree\nfour\n");
    for (tool, params, field) in [
        ("Read", json!({"file_path":"four.txt"}), "content"),
        ("Grep", json!({"pattern":"o", "path":"four.txt"}), "output"),
    ] {
        let id = spawn(&harness, json!({"tool": tool, "params": params})).await;
        let whole = async_call(&harness, "output", &id, json!({"block":true})).await;
        let text = whole["result"][field].as_str().unwrap();
        assert!(text.lines().count() > 1, "{whole}");
        let cut = async_call(&harness, "output", &id, json!({"tail_lines":1})).await;
        assert_eq!(
            cut["result"][field].as_str().unwrap(),
            text.lines().last().unwrap(),
            "{cut}"
        );
        assert!(text.ends_with("four") || text.ends_with("four\n"), "{text}");
    }
}

/// Bash's `timeout` (milliseconds) bounds a background task.
#[tokio::test]
async fn background_bash_timeout_bounds_the_task() {
    let harness = harness().await;
    let receipt = harness
        .call(
            "Bash",
            json!({"command": long_running_command(), "run_in_background":true, "timeout":500}),
        )
        .await
        .ok();
    let id = receipt["task_id"].as_str().unwrap();
    let out = async_call(
        &harness,
        "output",
        id,
        json!({"block":true, "timeout_ms":10000}),
    )
    .await;
    assert_eq!(out["status"], "timed_out", "{out}");
}

/// Background work belongs to the principal whose call created it: the
/// harness's Async runtime (bound to the default caller) sees its own
/// background Bash, never one started by another principal.
#[tokio::test]
async fn background_bash_is_owned_by_the_calling_principal() {
    use crate::tools::builtin::test_harness::Caller;
    let harness = harness().await;
    harness.bind_principal("did:peko:other").await;
    let mine = harness
        .call(
            "Bash",
            json!({"command":"echo owned", "run_in_background":true}),
        )
        .await
        .ok();
    let theirs = harness
        .call_as(
            &Caller::principal("did:peko:other"),
            "Bash",
            json!({"command":"echo foreign", "run_in_background":true}),
        )
        .await
        .ok();
    let id = |receipt: &Value| receipt["task_id"].as_str().expect("receipt").to_string();

    let status = async_call(&harness, "status", &id(&mine), json!({})).await;
    assert_eq!(status["tool_name"], "Bash", "owner sees its task: {status}");
    // Another principal's task reads exactly like one that does not exist.
    let missing = no_such_task(&harness, "status", "missing").await;
    for action in ["output", "status", "stop"] {
        let foreign = no_such_task(&harness, action, &id(&theirs)).await;
        assert_eq!(foreign, missing.replace("missing", &id(&theirs)));
    }
}

/// A dispatch that carries no principal cannot start background work, and
/// principal-scoped tools refuse it. (The dispatcher used to hand tools
/// `Some("")`, which passed their principal checks.)
#[tokio::test]
async fn principal_less_dispatch_cannot_start_background_work() {
    let harness = harness().await;
    let dispatch = |tool: &str, params: Value| {
        // The owner's stamp: this test is about the missing principal.
        let mut call = peko_engine::ToolCallSpec::new(tool, params);
        call.acting_for = Some(peko_tools_core::ActingFor::runtime());
        harness.tooling.dispatcher().execute(call)
    };

    let (display, _, ok) = dispatch(
        "Bash",
        json!({"command":"echo nobody", "run_in_background":true}),
    )
    .await
    .unwrap();
    assert!(!ok, "no principal, no background task");
    assert!(display.contains("Async runtime"), "{display}");

    let (display, _, ok) = dispatch(
        "Cron",
        json!({"action":"create", "message":"m", "delay":"5m"}),
    )
    .await
    .unwrap();
    assert!(!ok, "Cron must refuse a principal-less call");
    assert!(display.contains("peko context"), "{display}");
    assert!(harness.cron.jobs().is_empty());
}

/// `run_in_background` inside a background task body is moot: the body
/// runs inline and the one task carries the result — no second task.
#[tokio::test]
async fn async_spawn_of_background_bash_does_not_spawn_a_second_task() {
    let harness = harness().await;
    let before = harness.call("Async", json!({"action":"list"})).await.ok()["total"]
        .as_u64()
        .unwrap();
    let id = spawn(
        &harness,
        json!({"tool":"Bash", "params":{"command":"echo nested", "run_in_background":true}}),
    )
    .await;
    let out = async_call(&harness, "output", &id, json!({"block":true})).await;
    assert_eq!(out["status"], "completed", "{out}");
    assert!(
        out["result"]["stdout"].as_str().unwrap().contains("nested"),
        "the task holds the command's output, not another receipt: {out}"
    );
    let after = harness.call("Async", json!({"action":"list"})).await.ok()["total"]
        .as_u64()
        .unwrap();
    assert_eq!(after, before + 1, "exactly one task");
}

/// Foreground calls are not background tasks: their routing entries stay
/// out of `Async list` unless the call detaches on the foreground timeout,
/// which turns it into a visible, stoppable task.
#[tokio::test]
async fn only_detached_foreground_calls_appear_as_tasks() {
    let harness = ToolHarness::with_router_timeout(1).await;
    harness.register(Arc::new(Emit)).await;
    harness.register(Arc::new(Sleep)).await;

    harness.call("Emit", json!({"lines":1})).await.ok();
    let listed = harness.call("Async", json!({"action":"list"})).await.ok();
    assert_eq!(listed["total"], 0, "inline calls are not tasks: {listed}");

    let receipt = harness.call("Sleep", json!({"ms":30000})).await.ok();
    assert_eq!(receipt["_async_status"], "queued", "{receipt}");
    let id = receipt["task_id"].as_str().unwrap();
    let status = async_call(&harness, "status", id, json!({})).await;
    assert_eq!(
        status["status"], "running",
        "detached call is a task: {status}"
    );
    let stopped = async_call(&harness, "stop", id, json!({})).await;
    assert_eq!(stopped["success"], true, "{stopped}");
}

/// A foreground call that detaches on timeout becomes a task in the
/// calling principal's own registry — not in a process-wide one.
#[tokio::test]
async fn detached_foreground_calls_register_in_the_principals_registry() {
    use crate::tools::builtin::test_harness::PRINCIPAL;
    let harness = ToolHarness::with_router_timeout(1).await;
    harness.register(Arc::new(Sleep)).await;

    let receipt = harness.call("Sleep", json!({"ms":30000})).await.ok();
    let id = receipt["task_id"].as_str().unwrap().to_string();
    let registry = harness
        .tooling
        .task_registry_for(&peko_subject::PrincipalId(PRINCIPAL.into()));
    let entry = registry
        .read()
        .await
        .get(&id)
        .cloned()
        .expect("detached call registered in the principal's registry");
    assert_eq!(entry.config.principal_id.0, PRINCIPAL);
    async_call(&harness, "stop", &id, json!({})).await;
}

/// A foreground call still running at the foreground wait detaches: the
/// agent gets a receipt explaining how to follow up, the work keeps running
/// with no time limit, and its result is delivered to the calling session.
#[tokio::test]
async fn detached_foreground_call_runs_uncapped_and_reports_to_its_session() {
    use crate::tools::builtin::test_harness::{PRINCIPAL, SESSION};
    let harness = ToolHarness::with_router_timeout(1).await;
    harness.register(Arc::new(Sleep)).await;

    let receipt = harness.call("Sleep", json!({"ms":2500})).await.ok();
    assert_eq!(receipt["_async_status"], "queued", "{receipt}");
    assert_eq!(receipt["detached_after_secs"], 1, "{receipt}");
    let note = receipt["note"].as_str().unwrap();
    assert!(
        note.contains("no time limit") && note.contains("Async action output"),
        "{note}"
    );
    let id = receipt["task_id"].as_str().unwrap().to_string();
    let principal = peko_subject::PrincipalId(PRINCIPAL.into());
    let entry = harness
        .tooling
        .task_registry_for(&principal)
        .read()
        .await
        .get(&id)
        .cloned()
        .unwrap();
    assert_eq!(entry.config.timeout_secs, None, "detached work is uncapped");
    assert_eq!(entry.config.timeout_millis, None);

    let mut out = Value::Null;
    for _ in 0..100 {
        out = async_call(&harness, "output", &id, json!({})).await;
        if out["is_terminal"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(out["status"], "completed", "{out}");
    assert_eq!(out["result"], json!({"slept_ms": 2500}), "{out}");

    let executor = harness
        .tooling
        .async_executor_for(
            &principal,
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .await;
    let inbox = executor
        .inbox_registry()
        .peek_inbox(SESSION)
        .await
        .expect("the calling session has an inbox");
    let delivered = inbox.drain_all().await;
    assert_eq!(delivered.len(), 1, "completion delivered: {delivered:?}");
    assert!(format!("{delivered:?}").contains(&id), "{delivered:?}");
}

/// `list` counts the tasks still running; a blocking `output` without a
/// timeout waits on its default (minutes), not a second; a finished task's
/// status reports how long it ran.
#[tokio::test]
async fn list_counts_active_tasks_and_output_blocks_on_its_default_timeout() {
    let harness = harness().await;
    let quick = spawn(&harness, json!({"tool":"Emit", "params":{"lines":1}})).await;
    let slow = spawn(&harness, json!({"tool":"Sleep", "params":{"ms":1500}})).await;
    async_call(&harness, "output", &quick, json!({"block": true})).await;

    let listed = harness.call("Async", json!({"action":"list"})).await.ok();
    assert_eq!(listed["active"], 1, "{listed}");

    let out = async_call(&harness, "output", &slow, json!({"block": true})).await;
    assert_eq!(out["is_terminal"], true, "{out}");
    assert_eq!(out["result"]["slept_ms"], 1500, "{out}");
    assert!(out["elapsed_seconds"].as_i64().unwrap() >= 1, "{out}");
    let status = async_call(&harness, "status", &slow, json!({})).await;
    assert!(status["elapsed_seconds"].as_i64().unwrap() >= 1, "{status}");
    // The result is `output`'s; `status` stays small.
    for key in ["result", "parent_session_key", "metadata_type"] {
        assert!(status.get(key).is_none(), "{key}: {status}");
    }
}

/// A command that adds to `beat` ten times a second for about a minute,
/// or until it is killed.
#[cfg(unix)]
fn beating_command(beat: &std::path::Path) -> String {
    format!(
        "i=0; while [ $i -lt 600 ]; do echo x >> '{}'; i=$((i+1)); sleep 0.1; done",
        beat.display()
    )
}

/// Whether the command writing `beat` is still running.
#[cfg(unix)]
async fn beats(beat: &std::path::Path) -> bool {
    let size = || std::fs::metadata(beat).map_or(0, |m| m.len());
    let before = size();
    tokio::time::sleep(Duration::from_millis(600)).await;
    size() > before
}

/// `stop` ends the command itself, whichever way it came to run in the
/// background.
#[cfg(unix)]
#[tokio::test]
async fn stop_ends_a_spawned_and_a_detached_command() {
    let harness = ToolHarness::with_router_timeout(1).await;
    let spawned = harness.workspace().join("spawned.beat");
    let detached = harness.workspace().join("detached.beat");
    let spawned_id = spawn(
        &harness,
        json!({"tool":"Bash", "params":{"command": beating_command(&spawned)}}),
    )
    .await;
    let receipt = harness
        .call("Bash", json!({"command": beating_command(&detached)}))
        .await
        .ok();
    assert_eq!(receipt["_async_status"], "queued", "{receipt}");
    let detached_id = receipt["task_id"].as_str().unwrap().to_string();

    for (id, beat) in [(spawned_id, spawned), (detached_id, detached)] {
        assert!(beats(&beat).await, "{id} runs before it is stopped");
        let stopped = async_call(&harness, "stop", &id, json!({})).await;
        assert_eq!(stopped["success"], true, "{stopped}");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!beats(&beat).await, "{id} still runs after stop");
    }
}

/// A run that ends leaves the work it moved to the background running;
/// a run that is stopped while it waits on a call ends that call.
#[cfg(unix)]
#[tokio::test]
async fn only_an_aborted_run_ends_its_commands() {
    use crate::tools::builtin::test_harness::{PRINCIPAL, SESSION};
    let harness = ToolHarness::with_router_timeout(1).await;
    let call = |command: String, abort| {
        let mut call = peko_engine::ToolCallSpec::new("Bash", json!({ "command": command }));
        call.acting_for = Some(peko_tools_core::ActingFor::runtime());
        call.principal_id = Some(PRINCIPAL.into());
        call.session_id = Some(SESSION.into());
        call.workspace = Some(harness.workspace().display().to_string());
        call.abort_signal = Some(abort);
        harness.tooling.dispatcher().execute(call)
    };

    let kept = harness.workspace().join("kept.beat");
    let (run, abort) = tokio::sync::watch::channel(false);
    let (_, receipt, ok) = call(beating_command(&kept), abort).await.unwrap();
    assert!(ok, "{receipt}");
    drop(run);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(beats(&kept).await, "the run ended, its command goes on");
    let id = receipt["task_id"].as_str().unwrap().to_string();
    async_call(&harness, "stop", &id, json!({})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!beats(&kept).await, "stop still reaches it");

    let aborted = harness.workspace().join("aborted.beat");
    let (run, abort) = tokio::sync::watch::channel(false);
    let stop = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        run.send(true).unwrap();
    };
    let (ended, ()) = tokio::join!(call(beating_command(&aborted), abort), stop);
    ended.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!beats(&aborted).await, "an aborted run ends its command");
}
