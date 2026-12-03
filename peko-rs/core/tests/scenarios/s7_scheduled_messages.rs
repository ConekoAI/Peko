//! End-to-end scenario for scheduled messages: a real engine keeps a
//! message the local user wrote and sends it when its time comes.
//!
//! The unit tests cover the store, the requests and how a send's answer
//! is read. This covers what only a running engine shows: the task that
//! takes a due message and sends it through the same path as
//! `principal_send_stream` and `channel_post`.
//!
//! # What this test asserts
//!
//! 1. **To a peko** — the message, with its file, lands in the
//!    conversation as the user's own, and leaves the list. The peko's
//!    model is unreachable here, so its run fails: the message still
//!    counts as sent, because it was posted (it must not come back and
//!    be sent twice).
//! 2. **To a group** — the message is posted as the user, and the
//!    engine's copy of its file is removed afterwards.
//! 3. **Refused** — a message to a group that does not exist stays in
//!    the list with the reason, does not retry by itself, and can be
//!    cancelled.
//! 4. **Late** — a message whose time passed while the engine was off
//!    is sent when it starts.
//!
//! No model and no PekoHub are needed.

#[path = "../common/mod.rs"]
mod common;
use common::{DaemonGuard, PekoCli};
use serial_test::serial;
use std::time::{Duration, Instant};

use peko_core::ipc::packet::{RequestPacket, ResponsePacket, ScheduledMessage, ScheduledTarget};
use peko_core::ipc::DaemonClient;
use serde_json::{json, Value};

/// A model address that refuses connections.
const NO_MODEL: &str = "http://127.0.0.1:9/v1";

/// The fixture gives the engine a key for its model only when a mock
/// model is named (`PekoCli::cmd`). Without a key a send is refused
/// before anything is posted; with one, the message is posted and the
/// run then fails, which is the case these tests want. Call before
/// `PekoCli::new`.
fn name_a_model_that_refuses() {
    std::env::set_var("MOCK_LLM_URL", NO_MODEL);
}

/// Ready local fixture; its model's address refuses connections.
fn create_principal(cli: &PekoCli, name: &str) {
    common::create_mock_principal(cli, name, NO_MODEL);
}

async fn call(client: &DaemonClient, request: Value) -> anyhow::Result<ResponsePacket> {
    let packet: RequestPacket = serde_json::from_value(request).expect("a request packet");
    client.request_response(packet).await
}

async fn schedule(
    client: &DaemonClient,
    target: Value,
    text: &str,
    in_secs: i64,
    attachments: &[&std::path::Path],
) -> ScheduledMessage {
    let deliver_at = chrono::Utc::now() + chrono::Duration::seconds(in_secs);
    let resp = call(
        client,
        json!({
            "type": "scheduled_add", "request_id": 1,
            "target": target, "text": text, "deliver_at": deliver_at,
            "attachments": attachments.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        }),
    )
    .await
    .expect("scheduled_add succeeds");
    match resp {
        ResponsePacket::ScheduledSaved { message, .. } => message,
        other => panic!("expected ScheduledSaved, got {other:?}"),
    }
}

async fn waiting(client: &DaemonClient) -> Vec<ScheduledMessage> {
    match call(client, json!({"type": "scheduled_list", "request_id": 2}))
        .await
        .expect("scheduled_list succeeds")
    {
        ResponsePacket::ScheduledListResult { messages, .. } => messages,
        other => panic!("expected ScheduledListResult, got {other:?}"),
    }
}

/// Poll until `done` says so, or panic with `what` after `secs`.
async fn until<F, Fut>(what: &str, secs: u64, mut done: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The user's conversation with `name`, as JSON.
async fn conversation(client: &DaemonClient, name: &str) -> Value {
    let resp = call(
        client,
        json!({"type": "principal_log", "request_id": 3, "name": name, "peer": null,
               "limit": 50, "since_secs": null}),
    )
    .await
    .expect("principal_log succeeds");
    serde_json::to_value(&resp).unwrap()
}

/// Every event of `channel`, as JSON.
async fn events(client: &DaemonClient, channel: &str) -> Value {
    let resp = call(
        client,
        json!({"type": "channel_peek", "request_id": 4, "channel": channel, "since": null}),
    )
    .await
    .expect("channel_peek succeeds");
    serde_json::to_value(&resp).unwrap()
}

#[tokio::test]
#[serial]
async fn s7_a_scheduled_message_reaches_a_peko_once() {
    name_a_model_that_refuses();
    let cli = PekoCli::new();
    cli.install_ipc_endpoint_env();
    let name = "s7-peko";
    create_principal(&cli, name);
    let _guard = DaemonGuard::spawn(&cli);
    let client = DaemonClient::connect().await.expect("connect daemon");

    let file = cli.home().join("agenda.txt");
    std::fs::write(&file, "1. venue").unwrap();
    let kept = schedule(
        &client,
        json!({"kind": "peko", "name": name}),
        "good morning from the past",
        2,
        &[&file],
    )
    .await;
    assert_eq!(kept.target, ScheduledTarget::Peko { name: name.into() });
    // The engine sends its own copy: the original may go.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(waiting(&client).await.len(), 1);
    assert!(
        !conversation(&client, name)
            .await
            .to_string()
            .contains("good morning from the past"),
        "nothing is sent before its time"
    );

    until("the message to leave the list", 30, || async {
        let left = waiting(&client).await;
        assert!(
            left.iter().all(|m| m.error.is_none()),
            "the send was refused: {left:?}"
        );
        left.is_empty()
    })
    .await;
    until("the message to be in the conversation", 30, || async {
        conversation(&client, name)
            .await
            .to_string()
            .contains("good morning from the past")
    })
    .await;

    let log = conversation(&client, name).await;
    let mine: Vec<&Value> = log["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["text"] == "good morning from the past")
        .collect();
    assert_eq!(mine.len(), 1, "sent once: {log}");
    assert!(
        mine[0]["sender"].to_string().contains("local"),
        "it is the user's own message: {}",
        mine[0]
    );
    assert_eq!(
        mine[0]["attachments"][0]["name"], "agenda.txt",
        "its file went with it: {}",
        mine[0]
    );

    // The model is unreachable, so the run fails. The message was
    // posted all the same: it must not come back to be sent again.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        waiting(&client).await.is_empty(),
        "a posted message does not come back"
    );
}

#[tokio::test]
#[serial]
async fn s7_a_scheduled_message_is_posted_to_a_group_and_a_refused_one_waits() {
    name_a_model_that_refuses();
    let cli = PekoCli::new();
    cli.install_ipc_endpoint_env();
    let name = "s7-host";
    create_principal(&cli, name);
    let _guard = DaemonGuard::spawn(&cli);
    let client = DaemonClient::connect().await.expect("connect daemon");

    let created = call(
        &client,
        json!({"type": "channel_create", "request_id": 5, "creator_name": name, "name": "plans"}),
    )
    .await
    .expect("channel_create succeeds");
    let channel = serde_json::to_value(&created).unwrap()["channel"]
        .as_str()
        .expect("a channel id")
        .to_string();

    let file = cli.home().join("notes.md");
    std::fs::write(&file, "# notes").unwrap();
    let kept = schedule(
        &client,
        json!({"kind": "channel", "channel": channel}),
        "standup notes, scheduled",
        2,
        &[&file],
    )
    .await;
    let copy = std::path::PathBuf::from(&kept.attachments[0]);
    assert!(copy.is_file(), "the engine keeps its own copy: {copy:?}");

    // A group that does not exist: its send is refused when the time comes.
    let lost = schedule(
        &client,
        json!({"kind": "channel", "channel": "chan_nowhere1"}),
        "to nowhere",
        2,
        &[],
    )
    .await;

    until("the group message to be posted", 30, || async {
        events(&client, &channel)
            .await
            .to_string()
            .contains("standup notes, scheduled")
    })
    .await;
    let log = events(&client, &channel).await;
    let post = log["events"]
        .as_array()
        .expect("events")
        .iter()
        .find(|e| e["text"] == "standup notes, scheduled")
        .expect("the post");
    assert!(
        post["author"].to_string().contains("user:"),
        "posted as the user: {post}"
    );
    assert!(
        post["attachments"].to_string().contains("notes.md"),
        "with its file: {post}"
    );
    until(
        "the engine's copy of the file to be removed",
        10,
        || async { !copy.exists() },
    )
    .await;

    until("the refused message to say why", 30, || async {
        waiting(&client).await.iter().any(|m| m.error.is_some())
    })
    .await;
    let left = waiting(&client).await;
    assert_eq!(left.len(), 1, "only the refused one is left: {left:?}");
    assert_eq!(left[0].id, lost.id);
    let reason = left[0].error.clone().unwrap();
    assert!(!reason.is_empty());

    // It does not try again by itself.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        waiting(&client).await[0].error.as_deref(),
        Some(reason.as_str())
    );

    let cancelled = call(
        &client,
        json!({"type": "scheduled_cancel", "request_id": 6, "id": lost.id}),
    )
    .await
    .expect("scheduled_cancel succeeds");
    assert!(matches!(
        cancelled,
        ResponsePacket::Done { success: true, .. }
    ));
    assert!(waiting(&client).await.is_empty());
}

#[tokio::test]
#[serial]
async fn s7_a_message_due_while_the_engine_was_off_is_sent_when_it_starts() {
    name_a_model_that_refuses();
    let cli = PekoCli::new();
    cli.install_ipc_endpoint_env();
    let name = "s7-late";
    create_principal(&cli, name);

    let channel = {
        let guard = DaemonGuard::spawn(&cli);
        let client = DaemonClient::connect().await.expect("connect daemon");
        let created = call(
            &client,
            json!({"type": "channel_create", "request_id": 5, "creator_name": name, "name": "late"}),
        )
        .await
        .expect("channel_create succeeds");
        let channel = serde_json::to_value(&created).unwrap()["channel"]
            .as_str()
            .expect("a channel id")
            .to_string();
        schedule(
            &client,
            json!({"kind": "channel", "channel": channel}),
            "sent late",
            4,
            &[],
        )
        .await;
        drop(client);
        drop(guard);
        channel
    };

    // Its time passes with no engine running.
    tokio::time::sleep(Duration::from_secs(6)).await;

    let _guard = DaemonGuard::spawn(&cli);
    let client = DaemonClient::connect().await.expect("connect daemon again");
    until("the late message to be posted", 30, || async {
        events(&client, &channel)
            .await
            .to_string()
            .contains("sent late")
    })
    .await;
    assert!(waiting(&client).await.is_empty());
    let posts = events(&client, &channel).await["events"]
        .as_array()
        .expect("events")
        .iter()
        .filter(|e| e["text"] == "sent late")
        .count();
    assert_eq!(posts, 1, "sent once");
}
