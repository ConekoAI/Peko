//! Behavior tests for the `Cron` domain tool, driven through
//! [`CronTool::with_runtime`] against the file-backed test runtime.

use super::CronTool;
use crate::testing::FileCronRuntime;
use crate::{CronJobAction, ScheduleKind};
use peko_subject::PrincipalId;
use peko_tools_core::{Tool, ToolContext};
use serde_json::{json, Value};
use std::sync::Arc;

const ALICE: &str = "did:peko:alice";
const BOB: &str = "did:peko:bob";

struct Fixture {
    _dir: tempfile::TempDir,
    runtime: Arc<FileCronRuntime>,
    tool: CronTool,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Arc::new(FileCronRuntime::new(dir.path()));
        let tool = CronTool::with_runtime(runtime.clone());
        Self {
            _dir: dir,
            runtime,
            tool,
        }
    }

    async fn call(&self, principal: &str, params: Value) -> anyhow::Result<Value> {
        let ctx = ToolContext::for_hook_run("run", "call", "Cron")
            .with_acting_for(peko_tools_core::ActingFor::runtime())
            .with_principal_id(principal)
            .with_session_id("session-1");
        self.tool.execute_with_context(params, &ctx).await
    }

    async fn call_as(
        &self,
        principal: &str,
        params: Value,
        stamp: peko_tools_core::ActingFor,
    ) -> anyhow::Result<Value> {
        let ctx = ToolContext::for_hook_run("run", "call", "Cron")
            .with_acting_for(stamp)
            .with_principal_id(principal)
            .with_session_id("session-1");
        self.tool.execute_with_context(params, &ctx).await
    }

    async fn ok(&self, principal: &str, params: Value) -> Value {
        self.call(principal, params.clone())
            .await
            .unwrap_or_else(|e| panic!("{params} failed: {e}"))
    }

    async fn err(&self, principal: &str, params: Value) -> String {
        match self.call(principal, params.clone()).await {
            Ok(value) => panic!("{params} unexpectedly succeeded: {value}"),
            Err(e) => e.to_string(),
        }
    }

    async fn create(&self, principal: &str, params: Value) -> String {
        let mut params = params;
        params["action"] = json!("create");
        let created = self.ok(principal, params).await;
        created["id"].as_str().unwrap().to_string()
    }

    fn job(&self, principal: &str, id: &str) -> crate::CronJob {
        self.runtime
            .scheduler(&PrincipalId(principal.into()))
            .get_job(id)
            .unwrap()
            .unwrap_or_else(|| panic!("job {id} missing for {principal}"))
    }
}

const ACTIONS: [&str; 6] = ["create", "list", "delete", "update", "trigger", "history"];

#[tokio::test]
async fn unbound_tool_reports_missing_runtime() {
    let ctx = ToolContext::for_hook_run("run", "call", "Cron")
        .with_acting_for(peko_tools_core::ActingFor::runtime())
        .with_principal_id(ALICE);
    for action in ACTIONS {
        let error = CronTool::new()
            .execute_with_context(json!({"action": action}), &ctx)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("not initialized"),
            "{action}: {error}"
        );
    }
}

#[tokio::test]
async fn every_action_refuses_a_contextless_call() {
    let fx = Fixture::new();
    for action in ACTIONS {
        let error = fx
            .tool
            .execute(json!({"action": action}))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("use execute_with_context"),
            "{action}: {error}"
        );
    }
}

#[tokio::test]
async fn every_action_rejects_mistyped_arguments() {
    let fx = Fixture::new();
    for (action, bad) in [
        ("create", json!({"message": 7})),
        ("delete", json!({"id": 7})),
        ("update", json!({"enabled": "yes"})),
        ("trigger", json!({"label": 7})),
        ("history", json!({"limit": "ten"})),
    ] {
        let mut params = bad;
        params["action"] = json!(action);
        let error = fx.err(ALICE, params).await;
        assert!(error.contains("arguments"), "{action}: {error}");
    }
}

#[tokio::test]
async fn targeted_actions_require_an_id_or_label() {
    let fx = Fixture::new();
    for action in ["delete", "update", "trigger", "history"] {
        // `enabled` gives update something to change; the others ignore it.
        for params in [
            json!({"action": action, "enabled": true}),
            json!({"action": action, "enabled": true, "id": ""}),
        ] {
            let error = fx.err(ALICE, params).await;
            assert!(error.contains("id or label"), "{action}: {error}");
        }
    }
}

#[tokio::test]
async fn every_action_requires_a_principal_context() {
    let fx = Fixture::new();
    for action in ACTIONS {
        let error = fx
            .tool
            .execute_with_context(
                json!({"action": action, "id": "x", "message": "m", "delay": "5m"}),
                &ToolContext::for_hook_run("run", "call", "Cron")
                    .with_acting_for(peko_tools_core::ActingFor::runtime()),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("peko context"),
            "{action}: {error}"
        );
    }
}

#[tokio::test]
async fn create_message_job_records_owner_session_and_send_action() {
    let fx = Fixture::new();
    let id = fx
        .create(
            ALICE,
            json!({"message":"stand-up", "interval_ms":60000, "label":"standup"}),
        )
        .await;
    let job = fx.job(ALICE, &id);
    assert_eq!(job.principal_id.0, ALICE);
    assert_eq!(job.name, "standup");
    assert_eq!(job.origin_session.as_deref(), Some("session-1"));
    assert!(!job.delete_after_run);
    assert!(matches!(
        job.schedule,
        ScheduleKind::Every { every_ms: 60000 }
    ));
    assert!(matches!(
        job.action,
        CronJobAction::Send { ref message, target: None, model: None, when: None } if message == "stand-up"
    ));
}

#[tokio::test]
async fn create_tool_job_defaults_params_and_keeps_run_options() {
    let fx = Fixture::new();
    let id = fx
        .create(
            ALICE,
            json!({"tool":"Bash", "cron":"0 9 * * *", "timezone":"Europe/Paris",
                   "wake_on_completion":true, "timeout_secs":30}),
        )
        .await;
    let job = fx.job(ALICE, &id);
    assert!(
        job.name.starts_with("cron-"),
        "generated label: {}",
        job.name
    );
    assert!(matches!(
        job.schedule,
        ScheduleKind::Cron { ref expr, tz: Some(ref tz) } if expr == "0 9 * * *" && tz == "Europe/Paris"
    ));
    match job.action {
        CronJobAction::SpawnTool {
            tool_name,
            tool_params,
            wake_on_completion,
            timeout_secs,
        } => {
            assert_eq!(tool_name, "Bash");
            assert_eq!(tool_params, json!({}));
            assert_eq!(wake_on_completion, Some(true));
            assert_eq!(timeout_secs, Some(30));
        }
        other => panic!("expected SpawnTool, got {other:?}"),
    }
}

#[tokio::test]
async fn create_rejects_ambiguous_or_empty_job_shapes() {
    let fx = Fixture::new();
    for (params, needle) in [
        (
            json!({"tool":"Bash", "message":"m", "delay":"5m"}),
            "mutually exclusive",
        ),
        (json!({"delay":"5m"}), "requires either"),
        (json!({"message":"  ", "delay":"5m"}), "non-empty"),
        (json!({"tool":" ", "delay":"5m"}), "non-empty"),
        (json!({"message":"m"}), "No schedule"),
        (
            json!({"message":"m", "delay":"5m", "cron":"* * * * *"}),
            "`delay` and `cron` were given",
        ),
        (json!({"message":"m", "delay":"0s"}), "positive"),
        (json!({"message":"m", "cron":"not a cron"}), "Invalid cron"),
        (json!({"message":"m", "delay":"60"}), "needs a unit"),
        (json!({"message":"m", "at":"tomorrow"}), "is not a time"),
        (
            json!({"message":"m", "at":"2099-01-01T09:00:00Z", "timezone":"Asia/Tokyo"}),
            "already names one moment: leave out `timezone`",
        ),
        (
            json!({"message":"m", "at":"90m", "timezone":"Europe/Berlin"}),
            "'90m' already names one moment: leave out `timezone`",
        ),
        (
            json!({"message":"m", "delay":"5 minutes"}),
            "`delay` takes a number and a unit, e.g. 90s, 5m, 1h, 1d",
        ),
        (
            json!({"message":"m", "at":"2099-02-30T09:00", "timezone":"Asia/Tokyo"}),
            "is not a time",
        ),
        (
            json!({"message":"m", "interval_ms":1000}),
            "every_ms >= 60000",
        ),
        (
            json!({"message":"m", "delay":"5m", "timeout_secs":30}),
            "`timeout_secs` applies to `tool` jobs only",
        ),
        (
            json!({"message":"m", "delay":"5m", "params":{"a":1}, "wake_on_completion":true}),
            "`params`, `wake_on_completion` applies to `tool` jobs only",
        ),
        (
            json!({"message":"m", "interval_ms":600_000, "timezone":"Asia/Tokyo"}),
            "leave it out with `interval_ms`",
        ),
        (
            json!({"tool":"Bash", "delay":"5m", "timezone":"Asia/Tokyo"}),
            "leave it out with `delay`",
        ),
    ] {
        let mut params = params;
        params["action"] = json!("create");
        let error = fx.err(ALICE, params.clone()).await;
        assert!(error.contains(needle), "{params}: {error}");
    }
    assert!(
        fx.runtime.jobs().is_empty(),
        "rejections must not persist jobs"
    );
}

#[tokio::test]
async fn create_takes_one_schedule_and_one_shot_rules() {
    let fx = Fixture::new();
    let at = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let cases = [
        (json!({"at": at}), "at", true),
        (json!({"interval_ms": 60000}), "every", false),
        (json!({"cron": "* * * * *"}), "cron", false),
        (json!({"idle_ms": 150000}), "idle:2", false),
        (json!({"idle_ms": 10}), "idle:1", false),
        (json!({"delay": "90s"}), "at", true),
        (
            json!({"interval_ms": 60000, "one_shot": true}),
            "every",
            true,
        ),
    ];
    for (schedule, expected, one_shot) in cases {
        let mut params = schedule.clone();
        params["message"] = json!("tick");
        let id = fx.create(ALICE, params).await;
        let job = fx.job(ALICE, &id);
        let kind = match job.schedule {
            ScheduleKind::At { .. } => "at".to_string(),
            ScheduleKind::Every { .. } => "every".to_string(),
            ScheduleKind::Cron { .. } => "cron".to_string(),
            ScheduleKind::Idle { minutes } => format!("idle:{minutes}"),
        };
        assert_eq!(kind, expected, "{schedule}");
        assert_eq!(job.delete_after_run, one_shot, "{schedule}");
    }

    let fields = [
        ("at", json!(at)),
        ("interval_ms", json!(60000)),
        ("cron", json!("* * * * *")),
        ("idle_ms", json!(60000)),
    ];
    for (i, (first, a)) in fields.iter().enumerate() {
        for (second, b) in &fields[i + 1..] {
            let error = fx
                .err(
                    ALICE,
                    json!({"action": "create", "message": "tick", *first: a, *second: b}),
                )
                .await;
            assert!(
                error.contains(&format!("`{first}` and `{second}` were given")),
                "{error}"
            );
        }
    }
}

/// "9 on weekdays" fires Monday to Friday, whether the days are numbers or
/// names.
#[tokio::test]
async fn numeric_weekdays_are_crontabs() {
    use chrono::Datelike;
    let fx = Fixture::new();
    for (weekday, day) in [("1", "Mon"), ("0", "Sun"), ("7", "Sun"), ("5", "Fri")] {
        let id = fx
            .create(
                ALICE,
                json!({"message":"m", "cron": format!("0 9 * * {weekday}"), "timezone":"UTC"}),
            )
            .await;
        assert_eq!(
            fx.job(ALICE, &id).next_run.weekday().to_string(),
            day,
            "{weekday}"
        );
    }
}

/// An `at` without an offset is read in `timezone`; the job stores the
/// moment, and its next fire is shown.
#[tokio::test]
async fn a_one_shots_local_time_is_read_in_its_timezone() {
    let fx = Fixture::new();
    for (at, moment) in [
        ("2099-01-01T09:00", "2099-01-01T00:00:00Z"),
        ("2099-01-01 09:00:30", "2099-01-01T00:00:30Z"),
    ] {
        let id = fx
            .create(
                ALICE,
                json!({"message":"m", "at": at, "timezone":"Asia/Tokyo"}),
            )
            .await;
        let job = fx.job(ALICE, &id);
        assert_eq!(
            job.next_run,
            moment.parse::<chrono::DateTime<chrono::Utc>>().unwrap()
        );
        assert!(
            matches!(job.schedule, ScheduleKind::At { ref at } if at.ends_with("+09:00")),
            "{:?}",
            job.schedule
        );
        // Shown as it was asked for, whatever zone this machine is in.
        let shown = fx.ok(ALICE, json!({"action":"list"})).await;
        let jobs = shown["jobs"].as_array().unwrap();
        let shown = jobs.iter().find(|job| job["id"] == id.as_str()).unwrap();
        let next = shown["next_run_at"].as_str().unwrap();
        assert_eq!(&next[..16], at.replace(' ', "T").get(..16).unwrap());
        assert!(next.ends_with("+09:00"), "{next}");
    }
    // A length has no zone of its own: this machine's is used.
    let created = fx
        .ok(
            ALICE,
            json!({"action":"create", "message":"m", "delay":"5m"}),
        )
        .await;
    let next = chrono::DateTime::parse_from_rfc3339(created["next_run_at"].as_str().unwrap());
    let next = next.unwrap();
    let here = next.with_timezone(&crate::tools::machine_zone());
    assert_eq!(next.naive_local(), here.naive_local(), "{created}");
    // Clocks change on the last Sunday of March and of October.
    for (at, why) in [
        ("2030-03-31T02:30", "does not exist"),
        ("2030-10-27T02:30", "happens twice"),
    ] {
        let error = fx
            .err(
                ALICE,
                json!({"action":"create", "message":"m", "at": at, "timezone":"Europe/Berlin"}),
            )
            .await;
        assert!(error.contains(why), "{at}: {error}");
    }
}

#[tokio::test]
async fn list_returns_only_the_callers_jobs() {
    let fx = Fixture::new();
    let mine = fx.create(ALICE, json!({"message":"a", "delay":"5m"})).await;
    fx.create(BOB, json!({"message":"b", "delay":"5m"})).await;
    let listed = fx.ok(ALICE, json!({"action":"list"})).await;
    assert_eq!(listed["count"], 1, "{listed}");
    assert_eq!(listed["jobs"][0]["id"], mine.as_str());
}

/// A cron expression without a timezone runs in the machine's zone, which
/// is recorded on the job; an explicit zone is kept and a bad one refused.
/// `list` reports each job's schedule in the fields `create` takes.
#[tokio::test]
async fn cron_schedules_default_to_the_local_timezone_and_list_shows_them() {
    let fx = Fixture::new();
    let local = fx
        .create(ALICE, json!({"message":"m", "cron":"0 9 * * *"}))
        .await;
    let ScheduleKind::Cron { tz, .. } = fx.job(ALICE, &local).schedule else {
        panic!("cron schedule");
    };
    let expected = iana_time_zone::get_timezone()
        .ok()
        .filter(|tz| tz.parse::<chrono_tz::Tz>().is_ok());
    assert_eq!(tz, expected, "the machine's zone is recorded");

    let berlin = fx
        .create(
            ALICE,
            json!({"message":"m", "cron":"0 9 * * *", "timezone":"Europe/Berlin"}),
        )
        .await;
    let error = fx
        .err(
            ALICE,
            json!({"action":"create", "message":"m", "cron":"0 9 * * *", "timezone":"Mars/Olympus"}),
        )
        .await;
    assert!(error.contains("Invalid timezone 'Mars/Olympus'"), "{error}");
    fx.create(
        ALICE,
        json!({"tool":"Bash", "params":{"command":"true"}, "interval_ms":60000}),
    )
    .await;

    let listed = fx.ok(ALICE, json!({"action":"list"})).await;
    let schedule_of = |id: &str| {
        listed["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["id"] == id)
            .map(|job| job["schedule"].clone())
            .unwrap()
    };
    assert_eq!(
        schedule_of(&berlin),
        json!({"cron":"0 9 * * *", "timezone":"Europe/Berlin"})
    );
    assert_eq!(schedule_of(&local)["cron"], "0 9 * * *");
    let message_job = listed["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == berlin.as_str())
        .unwrap();
    assert_eq!(message_job["message"], "m", "{message_job}");
    assert!(
        listed["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["schedule"] == json!({"interval_ms": 60000})),
        "{listed}"
    );
}

#[tokio::test]
async fn delete_by_id_or_label_removes_only_the_callers_job() {
    let fx = Fixture::new();
    let by_id = fx.create(ALICE, json!({"message":"a", "delay":"5m"})).await;
    let by_label = fx
        .create(
            ALICE,
            json!({"message":"b", "delay":"5m", "label":"nightly"}),
        )
        .await;
    let deleted = fx.ok(ALICE, json!({"action":"delete", "id": by_id})).await;
    assert_eq!(deleted["cancelled"], true);
    let deleted = fx
        .ok(ALICE, json!({"action":"delete", "label":"nightly"}))
        .await;
    assert_eq!(deleted["id"], by_label.as_str());
    assert!(fx.runtime.jobs().is_empty());
}

/// A job is found by its id or its label in any selector, and a miss names
/// the jobs there are, only those the run may see.
#[tokio::test]
async fn a_job_is_named_by_id_or_label_and_a_miss_lists_them() {
    use peko_tools_core::{ActingFor, Compartment, Trust};
    let fx = Fixture::new();
    let error = fx.err(ALICE, json!({"action":"delete", "id":"x"})).await;
    assert!(error.contains("you have no jobs"), "{error}");

    let mut ids = Vec::new();
    for label in ["water", "standup", "standup"] {
        ids.push(
            fx.create(
                ALICE,
                json!({"message":"m", "interval_ms":900_000, "label":label}),
            )
            .await,
        );
    }
    for action in ["update", "trigger", "history"] {
        for selector in [
            json!({"id":"water"}),
            json!({"job_id": ids[0]}),
            json!({"label": ids[0]}),
        ] {
            let mut params = selector;
            params["action"] = json!(action);
            if action == "update" {
                params["enabled"] = json!(true);
            }
            let out = fx.ok(ALICE, params.clone()).await;
            assert_eq!(out["id"], ids[0].as_str(), "{params}: {out}");
        }
        let mut params = json!({"action": action, "id":"standup"});
        if action == "update" {
            params["enabled"] = json!(false);
        }
        let error = fx.err(ALICE, params).await;
        assert!(
            error.contains("2 jobs") && error.contains(&ids[1]) && error.contains(&ids[2]),
            "{error}"
        );
    }

    let error = fx
        .err(ALICE, json!({"action":"trigger", "id":"nope"}))
        .await;
    assert!(
        error.contains(&format!("{} (water)", ids[0])) && !error.contains(ALICE),
        "{error}"
    );
    let visitor = ActingFor {
        actor: "user:hub:ana".into(),
        trust: Trust::Untrusted,
        compartment: Compartment::Conversation {
            channel: "dm_ana".into(),
        },
        ..ActingFor::runtime()
    };
    for name in ["water", "nope"] {
        for action in ["trigger", "history"] {
            let error = fx
                .call_as(ALICE, json!({"action":action, "id":name}), visitor.clone())
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("you have no jobs"), "{name}: {error}");
        }
    }
}

/// `list` says how a job's last run went and why a job stopped, and gives
/// times in the job's zone; `update` returns what it changed.
#[tokio::test]
async fn list_and_update_show_a_jobs_state() {
    let fx = Fixture::new();
    let id = fx
        .create(
            ALICE,
            json!({"message":"m", "cron":"0 9 * * *", "timezone":"Asia/Tokyo"}),
        )
        .await;
    let idle = fx
        .create(ALICE, json!({"message":"m", "idle_ms":3_600_000}))
        .await;
    let listed = |all: Value, id: &str| {
        let jobs = all["jobs"].as_array().unwrap().clone();
        jobs.into_iter().find(|job| job["id"] == id).unwrap()
    };
    let all = fx.ok(ALICE, json!({"action":"list"})).await;
    let job = listed(all.clone(), &id);
    let next = job["next_run_at"].as_str().unwrap();
    assert!(next.ends_with("T09:00:00+09:00"), "{job}");
    assert!(job.get("last_status").is_none(), "{job}");
    assert_eq!(listed(all, &idle)["next_run_at"], Value::Null);

    let scheduler = fx.runtime.scheduler(&PrincipalId(ALICE.into()));
    for _ in 0..3 {
        scheduler
            .update_job_after_run(&id, "error", chrono::Utc::now())
            .unwrap();
    }
    scheduler.set_job_enabled(&id, false).unwrap();
    let job = listed(fx.ok(ALICE, json!({"action":"list"})).await, &id);
    assert_eq!(job["status"], "disabled after 3 failed runs in a row");
    assert_eq!(job["last_status"], "error");
    assert_eq!(job["consecutive_failures"], 3);
    assert!(job["last_run_at"].is_string(), "{job}");

    // Slowed down for want of a usable model, it says why it waits.
    for _ in 0..3 {
        let at = chrono::Utc::now();
        scheduler.record_model_unusable(&idle, at, at).unwrap();
    }
    let job = listed(fx.ok(ALICE, json!({"action":"list"})).await, &idle);
    let status = job["status"].as_str().unwrap();
    assert!(status.starts_with("active, but tries only once an hour"));
    assert!(status.contains("its model cannot be used"), "{status}");
    scheduler.set_job_enabled(&idle, false).unwrap();
    let job = listed(fx.ok(ALICE, json!({"action":"list"})).await, &idle);
    assert_eq!(job["status"], "disabled", "paused by hand, not by failures");

    let updated = fx
        .ok(
            ALICE,
            json!({"action":"update", "id": id, "cron":"0 8 * * 1"}),
        )
        .await;
    assert_eq!(
        updated["schedule"],
        json!({"cron":"0 8 * * 1", "timezone":"Asia/Tokyo"})
    );
    let next = updated["next_run_at"].as_str().unwrap();
    assert!(next.ends_with("T08:00:00+09:00"), "{updated}");
    assert!(updated.get("enabled").is_none(), "{updated}");
    let paused = fx
        .ok(ALICE, json!({"action":"update", "id": id, "enabled":false}))
        .await;
    assert_eq!(paused, json!({"updated":true, "id": id, "enabled":false}));
}

/// The runtime's own jobs stop only when the owner asks in person:
/// genesis and scheduled turns may retune `keepalive` and `memory`, but
/// not delete or pause them. Other jobs are theirs to manage.
#[tokio::test]
async fn only_the_owner_in_person_deletes_or_pauses_a_seeded_job() {
    use peko_tools_core::{ActingFor, Origin};
    let fx = Fixture::new();
    let id = fx
        .create(ALICE, json!({"message":"tick", "interval_ms":600000}))
        .await;
    let mut seeded = fx.job(ALICE, &id);
    seeded.id = "keepalive".into();
    seeded.name = "heartbeat".into();
    fx.runtime
        .scheduler(&PrincipalId(ALICE.into()))
        .add_job(&seeded)
        .unwrap();
    let scheduled = ActingFor {
        origin: Origin::Cron {
            job_id: "genesis".into(),
        },
        ..ActingFor::runtime()
    };
    let owner_message = ActingFor {
        actor: "user:local:local".into(),
        origin: Origin::Ingress { channel: None },
        ..ActingFor::runtime()
    };

    for params in [
        json!({"action":"delete", "id":"keepalive"}),
        json!({"action":"delete", "job_id":"keepalive"}),
        json!({"action":"delete", "label":"heartbeat"}),
        json!({"action":"delete", "id":"heartbeat"}),
        json!({"action":"update", "id":"keepalive", "enabled":false}),
        json!({"action":"update", "job_id":"heartbeat", "enabled":false}),
    ] {
        let error = fx
            .call_as(ALICE, params.clone(), scheduled.clone())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("runtime's own jobs"), "{params}: {error}");
    }
    assert!(fx.job(ALICE, "keepalive").enabled);

    // Retuning in place stays open to the scheduled run.
    fx.call_as(
        ALICE,
        json!({"action":"update", "id":"keepalive", "interval_ms":1800000}),
        scheduled.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        fx.job(ALICE, "keepalive").schedule,
        ScheduleKind::Every {
            every_ms: 1_800_000
        }
    );
    // A job of the principal's own is not guarded.
    fx.call_as(ALICE, json!({"action":"delete", "id": id}), scheduled)
        .await
        .unwrap();

    fx.call_as(
        ALICE,
        json!({"action":"delete", "id":"keepalive"}),
        owner_message,
    )
    .await
    .unwrap();
    assert!(fx.runtime.jobs().is_empty());
}

#[tokio::test]
async fn update_toggles_enabled_resets_failures_and_sets_wake() {
    let fx = Fixture::new();
    let id = fx
        .create(
            ALICE,
            json!({"tool":"Bash", "interval_ms":60000, "label":"poll"}),
        )
        .await;
    let scheduler = fx.runtime.scheduler(&PrincipalId(ALICE.into()));
    scheduler
        .update_job_after_run(&id, "failed", chrono::Utc::now())
        .unwrap();
    assert_eq!(fx.job(ALICE, &id).consecutive_failures, 1);

    fx.ok(
        ALICE,
        json!({"action":"update", "label":"poll", "enabled":false}),
    )
    .await;
    assert!(!fx.job(ALICE, &id).enabled);
    assert_eq!(
        fx.job(ALICE, &id).consecutive_failures,
        1,
        "disable keeps the count"
    );

    fx.ok(
        ALICE,
        json!({"action":"update", "id": id, "enabled":true, "wake_on_completion":true}),
    )
    .await;
    let job = fx.job(ALICE, &id);
    assert!(job.enabled);
    assert_eq!(
        job.consecutive_failures, 0,
        "re-enable resets the retry budget"
    );
    assert!(matches!(
        job.action,
        CronJobAction::SpawnTool {
            wake_on_completion: Some(true),
            ..
        }
    ));

    let error = fx.err(ALICE, json!({"action":"update", "id": id})).await;
    assert!(
        error.contains("enabled") || error.contains("wake"),
        "{error}"
    );
}

/// A message job can carry its own model: set at create, changed or
/// cleared by update. A tool job runs no turn, so it takes none.
#[tokio::test]
async fn message_jobs_carry_their_own_model() {
    let fx = Fixture::new();
    let model_of = |job: crate::CronJob| match job.action {
        CronJobAction::Send { model, .. } => model,
        other => panic!("expected Send, got {other:?}"),
    };
    let id = fx
        .create(
            ALICE,
            json!({"message":"tidy memory", "interval_ms":86_400_000, "model":"cheap"}),
        )
        .await;
    assert_eq!(model_of(fx.job(ALICE, &id)).as_deref(), Some("cheap"));
    let listed = fx.ok(ALICE, json!({"action":"list"})).await;
    assert!(listed.to_string().contains("cheap"), "{listed}");

    fx.ok(ALICE, json!({"action":"update", "id": id, "model":"other"}))
        .await;
    assert_eq!(model_of(fx.job(ALICE, &id)).as_deref(), Some("other"));
    assert!(fx.job(ALICE, &id).enabled, "a model change leaves the rest");

    fx.ok(ALICE, json!({"action":"update", "id": id, "model":""}))
        .await;
    assert_eq!(model_of(fx.job(ALICE, &id)), None, "empty clears");

    // Neither asks for anything a message job does not do.
    fx.create(
        ALICE,
        json!({"message":"m", "delay":"5m", "params":{}, "wake_on_completion":false}),
    )
    .await;
    fx.ok(
        ALICE,
        json!({"action":"update", "id": id, "wake_on_completion":false}),
    )
    .await;
    let error = fx
        .err(
            ALICE,
            json!({"action":"update", "id": id, "wake_on_completion":true}),
        )
        .await;
    assert!(
        error.contains("`wake_on_completion` applies to tool jobs only"),
        "{error}"
    );

    let error = fx
        .err(
            ALICE,
            json!({"action":"create", "tool":"Bash", "interval_ms":60000, "model":"cheap"}),
        )
        .await;
    assert!(
        error.contains("`model` applies to `message` jobs"),
        "{error}"
    );
    let tool_job = fx
        .create(ALICE, json!({"tool":"Bash", "interval_ms":60000}))
        .await;
    let error = fx
        .err(
            ALICE,
            json!({"action":"update", "id": tool_job, "model":"cheap"}),
        )
        .await;
    assert!(error.contains("message jobs only"), "{error}");
}

/// `when` (ADR-083): set at create or update on recurring message jobs;
/// refused on one-shots and tool jobs. A quiet tick advances the
/// schedule without a run row or a failure.
#[tokio::test]
async fn message_jobs_choose_when_a_fire_runs_its_turn() {
    let fx = Fixture::new();
    let when_of = |job: crate::CronJob| match job.action {
        CronJobAction::Send { when, .. } => when,
        other => panic!("expected Send, got {other:?}"),
    };
    let id = fx
        .create(
            ALICE,
            json!({"message":"tick", "interval_ms":600_000, "when":"attention"}),
        )
        .await;
    assert_eq!(
        when_of(fx.job(ALICE, &id)),
        Some(crate::FireWhen::Attention)
    );
    let listed = fx.ok(ALICE, json!({"action":"list"})).await;
    assert!(listed.to_string().contains("attention"), "{listed}");
    fx.ok(ALICE, json!({"action":"update", "id": id, "when":"always"}))
        .await;
    assert_eq!(when_of(fx.job(ALICE, &id)), Some(crate::FireWhen::Always));

    let error = fx
        .err(
            ALICE,
            json!({"action":"create", "message":"once", "delay":"5m", "when":"attention"}),
        )
        .await;
    assert!(error.contains("recurring"), "{error}");
    let error = fx
        .err(
            ALICE,
            json!({"action":"create", "tool":"Bash", "interval_ms":60000, "when":"attention"}),
        )
        .await;
    assert!(
        error.contains("`when` applies to `message` jobs"),
        "{error}"
    );
    let error = fx
        .err(
            ALICE,
            json!({"action":"update", "id": id, "when":"sometimes"}),
        )
        .await;
    assert!(error.contains("arguments"), "{error}");

    // ADR-080 D9: `quiet` waits on interval and cron schedules; an idle
    // schedule already waits for quiet, and a one-shot always runs.
    fx.ok(ALICE, json!({"action":"update", "id": id, "when":"quiet"}))
        .await;
    assert_eq!(when_of(fx.job(ALICE, &id)), Some(crate::FireWhen::Quiet));
    let nightly = fx
        .create(
            ALICE,
            json!({"message":"dream", "cron":"0 3 * * *", "when":"quiet"}),
        )
        .await;
    assert_eq!(
        when_of(fx.job(ALICE, &nightly)),
        Some(crate::FireWhen::Quiet)
    );
    let error = fx
        .err(
            ALICE,
            json!({"action":"create", "message":"x", "idle_ms":3_600_000, "when":"quiet"}),
        )
        .await;
    assert!(error.contains("idle schedule"), "{error}");
    let error = fx
        .err(
            ALICE,
            json!({"action":"create", "message":"once", "delay":"5m", "when":"quiet"}),
        )
        .await;
    assert!(error.contains("recurring"), "{error}");

    let scheduler = fx.runtime.scheduler(&PrincipalId(ALICE.into()));
    let before = fx.job(ALICE, &id);
    let next = chrono::Utc::now() + chrono::Duration::minutes(10);
    assert!(scheduler.record_quiet(&id, next).unwrap());
    let after = fx.job(ALICE, &id);
    assert_eq!(after.next_run, next);
    assert_eq!(after.last_status.as_deref(), Some(crate::QUIET_STATUS));
    assert_eq!(after.last_run, before.last_run);
    assert_eq!(after.run_count, before.run_count);
    assert_eq!(after.consecutive_failures, 0);
    assert!(scheduler
        .get_run_history(&id, 10)
        .unwrap_or_default()
        .is_empty());
}

#[tokio::test]
async fn trigger_fires_disabled_jobs_and_coalesces_in_flight_runs() {
    let fx = Fixture::new();
    let id = fx
        .create(ALICE, json!({"tool":"Bash", "interval_ms":60000}))
        .await;
    fx.ok(ALICE, json!({"action":"update", "id": id, "enabled":false}))
        .await;
    let first = fx.ok(ALICE, json!({"action":"trigger", "id": id})).await;
    assert_eq!(first["triggered"], true);
    let second = fx.ok(ALICE, json!({"action":"trigger", "id": id})).await;
    assert_eq!(first["run_id"], second["run_id"], "in-flight run coalesces");
}

#[tokio::test]
async fn history_is_newest_first_with_default_and_capped_limits() {
    let fx = Fixture::new();
    let id = fx
        .create(ALICE, json!({"tool":"Bash", "interval_ms":60000}))
        .await;
    let scheduler = fx.runtime.scheduler(&PrincipalId(ALICE.into()));
    let start = chrono::Utc::now() - chrono::Duration::hours(2);
    for minute in 0..60 {
        scheduler
            .record_run(&crate::CronRun {
                id: format!("run_{minute:02}"),
                job_id: id.clone(),
                started_at: start + chrono::Duration::minutes(minute),
                finished_at: Some(start + chrono::Duration::minutes(minute)),
                status: "success".into(),
                output: None,
                error: None,
            })
            .unwrap();
    }
    let history = fx.ok(ALICE, json!({"action":"history", "id": id})).await;
    assert_eq!(history["count"], 10, "default limit");
    assert_eq!(history["runs"][0]["id"], "run_59", "newest first");
    for (limit, expected) in [(0, 1), (3, 3), (500, 50)] {
        let history = fx
            .ok(ALICE, json!({"action":"history", "id": id, "limit": limit}))
            .await;
        assert_eq!(history["count"], expected, "limit {limit}");
    }
}

/// Regression: one-shot jobs reap themselves after firing, but their run
/// history is retained so "what did my reminder do?" stays answerable. The
/// per-principal ownership check used to consult only live jobs, making
/// that history unreachable through the tool.
#[tokio::test]
async fn history_of_a_fired_one_shot_job_stays_readable_by_its_owner_only() {
    let fx = Fixture::new();
    let id = fx
        .create(
            ALICE,
            json!({"message":"remind me", "delay":"1m", "label":"reminder"}),
        )
        .await;
    let run_id = fx.runtime.fire_and_reap(&id, "success").unwrap();
    assert!(fx.runtime.jobs().is_empty(), "one-shot job reaped");

    let history = fx.ok(ALICE, json!({"action":"history", "id": id})).await;
    assert_eq!(history["count"], 1, "{history}");
    assert_eq!(history["runs"][0]["id"], run_id.as_str());

    let error = fx.err(BOB, json!({"action":"history", "id": id})).await;
    assert!(error.contains("not found"), "{error}");
    let error = fx
        .err(ALICE, json!({"action":"history", "label":"reminder"}))
        .await;
    assert!(
        error.contains("not found"),
        "labels resolve live jobs only: {error}"
    );
}

#[tokio::test]
async fn other_principals_cannot_reach_a_job_by_id_or_label() {
    let fx = Fixture::new();
    let id = fx
        .create(
            ALICE,
            json!({"tool":"Bash", "interval_ms":60000, "label":"private"}),
        )
        .await;
    for selector in [json!({"id": id}), json!({"label": "private"})] {
        for (action, extra) in [
            ("delete", json!({})),
            ("update", json!({"enabled": false})),
            ("trigger", json!({})),
            ("history", json!({})),
        ] {
            let mut params = selector.clone();
            params["action"] = json!(action);
            for (key, value) in extra.as_object().unwrap() {
                params[key] = value.clone();
            }
            let error = fx.err(BOB, params.clone()).await;
            assert!(error.contains("not found"), "{params}: {error}");
        }
    }
    let job = fx.job(ALICE, &id);
    assert!(job.enabled, "refused update must not apply");
    let runs = fx
        .runtime
        .scheduler(&PrincipalId(ALICE.into()))
        .get_run_history(&id, 10)
        .unwrap();
    assert!(runs.is_empty(), "refused trigger must not fire");
}

#[tokio::test]
async fn unknown_action_is_rejected() {
    let fx = Fixture::new();
    let error = fx.err(ALICE, json!({"action":"purge"})).await;
    assert!(error.contains("supported action"), "{error}");
}
