//! Two computers, a host and a lending one, joined by a fake tunnel that
//! hands each frame to the other side's service (ADR-145).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::*;
use crate::security::device_list::did_of;
use crate::tunnel::{TunnelHandle, TunnelMessage};

const ADA: &str = "did:key:z6MkAda";

struct FakeEnv {
    computers: Mutex<Vec<(String, Option<String>)>>,
    hosted: Vec<(String, String)>,
    /// What `run_here` saw, and whether it should wait for the abort.
    seen: Mutex<Vec<peko_engine::tooling::ToolCallSpec>>,
    hang: bool,
}

#[async_trait]
impl LendingEnv for FakeEnv {
    async fn own_computers(&self) -> Option<Vec<(String, Option<String>)>> {
        Some(self.computers.lock().unwrap().clone())
    }
    async fn hosted_peko(&self, peko: &str) -> Option<String> {
        self.hosted
            .iter()
            .find(|(k, _)| k == peko)
            .map(|(_, n)| n.clone())
    }
    async fn peko_key(&self, id: &str) -> Option<String> {
        (id == "ada").then(|| ADA.to_string())
    }
    async fn hosted_pekos(&self) -> Vec<(String, String)> {
        self.hosted.clone()
    }
    async fn run_here(&self, call: peko_engine::tooling::ToolCallSpec) -> (String, Value, bool) {
        let mut abort = call.abort_signal.clone();
        let params = call.params.clone();
        self.seen.lock().unwrap().push(call);
        if self.hang {
            if let Some(rx) = abort.as_mut() {
                while !*rx.borrow() {
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            return (
                "Error: interrupted".into(),
                json!("Error: interrupted"),
                false,
            );
        }
        let out =
            json!({"content": format!("read {}", params["file_path"].as_str().unwrap_or("?"))});
        (out.to_string(), out, true)
    }
}

struct Pair {
    host: Arc<LendingService>,
    lender: Arc<LendingService>,
    host_env: Arc<FakeEnv>,
    lender_env: Arc<FakeEnv>,
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
}

fn service(
    key: &SigningKey,
    name: &str,
    dir: &std::path::Path,
    env: Arc<FakeEnv>,
) -> (Arc<LendingService>, mpsc::Receiver<TunnelMessage>) {
    let (tx, rx) = mpsc::channel(64);
    let slot = Arc::new(tokio::sync::RwLock::new(Some(TunnelHandle::new(tx))));
    let svc = Arc::new(LendingService::new(
        did_of(key),
        Arc::new(key.clone()),
        name.into(),
        dir,
        slot,
        env,
    ));
    (svc, rx)
}

/// Which frames a fake tunnel loses on the way.
type Lose = fn(&TunnelMessage) -> bool;

fn lose_nothing(_: &TunnelMessage) -> bool {
    false
}

/// Deliver what `from` sends to `to`, as the tunnel dispatcher does,
/// losing the frames `lose` names.
fn pump(mut rx: mpsc::Receiver<TunnelMessage>, to: Arc<LendingService>, lose: Lose) {
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if lose(&msg) {
                continue;
            }
            let to = Arc::clone(&to);
            tokio::spawn(async move {
                match msg {
                    TunnelMessage::TunnelToolCall {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_call(&s, &statement).await,
                    TunnelMessage::TunnelToolResult {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_result(&s, &statement).await,
                    TunnelMessage::TunnelToolCancel {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_cancel(&s, &statement).await,
                    TunnelMessage::TunnelLendingOffer {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_offer(&s, &statement).await,
                    TunnelMessage::TunnelLendingAsk {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_ask(&s, &statement).await,
                    TunnelMessage::TunnelLendingWithdraw {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_withdraw(&s, &statement).await,
                    TunnelMessage::TunnelLendingReceipt {
                        source_runtime_id: s,
                        statement,
                        ..
                    } => to.on_receipt(&s, &statement).await,
                    other => panic!("unexpected frame {other:?}"),
                }
            });
        }
    });
}

fn pair(hang: bool) -> Pair {
    pair_losing(hang, lose_nothing)
}

/// A pair whose frames from the host to the lending computer are lost
/// when `lose` says so.
fn pair_losing(hang: bool, lose: Lose) -> Pair {
    let host_key = SigningKey::from_bytes(&[7; 32]);
    let lender_key = SigningKey::from_bytes(&[8; 32]);
    let computers = vec![
        (did_of(&host_key), Some("Server".to_string())),
        (did_of(&lender_key), Some("Mac mini".to_string())),
    ];
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("code");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.txt"), "hi").unwrap();
    let host_env = Arc::new(FakeEnv {
        computers: Mutex::new(computers.clone()),
        hosted: vec![(ADA.into(), "ada".into())],
        seen: Mutex::default(),
        hang: false,
    });
    let lender_env = Arc::new(FakeEnv {
        computers: Mutex::new(computers),
        hosted: vec![],
        seen: Mutex::default(),
        hang,
    });
    let (host, host_rx) = service(
        &host_key,
        "Server",
        &dir.path().join("host"),
        Arc::clone(&host_env),
    );
    let (lender, lender_rx) = service(
        &lender_key,
        "Mac mini",
        &dir.path().join("lender"),
        Arc::clone(&lender_env),
    );
    pump(host_rx, Arc::clone(&lender), lose);
    pump(lender_rx, Arc::clone(&host), lose_nothing);
    Pair {
        host,
        host_env,
        lender,
        lender_env,
        root: root.canonicalize().unwrap(),
        _dir: dir,
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

impl Pair {
    async fn lend(&self, tools: &[&str], ask: &[&str]) {
        // The host introduces its pekos, as at connect.
        self.host.ask_offers(None).await;
        settle().await;
        let (key, name, host) = self.lender.resolve_peko("ada", None).await.unwrap();
        assert_eq!((key.as_str(), name.as_str()), (ADA, "ada"));
        self.lender
            .lend(
                &key,
                Lent {
                    name,
                    host,
                    tools: tools.iter().map(|t| (*t).to_string()).collect(),
                    roots: vec![self.root.to_string_lossy().into_owned()],
                    ask: ask.iter().map(|t| (*t).to_string()).collect(),
                },
            )
            .await
            .unwrap();
        settle().await;
    }

    fn owner() -> peko_tools_core::ActingFor {
        peko_tools_core::ActingFor::runtime()
    }

    async fn call(
        &self,
        tool: &str,
        params: Value,
    ) -> Result<wire::ResultStatement, host::Refusal> {
        let to = self.host.route(Some("run_1"), tool).expect("attached");
        self.host
            .call(&to, ADA, "run_1", tool, params, &Self::owner(), None)
            .await
    }

    /// Send a call in the background.
    fn spawn_call(
        &self,
        tool: &'static str,
        params: Value,
    ) -> tokio::task::JoinHandle<Result<wire::ResultStatement, host::Refusal>> {
        let host = Arc::clone(&self.host);
        let to = host.route(Some("run_1"), tool).expect("attached");
        tokio::spawn(async move {
            host.call(&to, ADA, "run_1", tool, params, &Pair::owner(), None)
                .await
        })
    }

    async fn waiting_ids(&self) -> Vec<String> {
        self.lender.status().await["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["call_id"].as_str().unwrap().to_string())
            .collect()
    }
}

#[tokio::test]
async fn two_computers_of_one_name_are_told_apart_by_id() {
    let p = pair(false);
    p.lend(&["Read"], &[]).await;
    let lender = p.host.list(ADA, "run_1").await.remove(1).id;
    *p.host_env.computers.lock().unwrap() = vec![
        ("did:key:zOther".into(), Some("Ana\u{2019}s Mac".into())),
        (lender.clone(), Some("Ana\u{2019}s Mac".into())),
    ];
    let refused = p
        .host
        .use_machine(ADA, "run_1", "sess_1", "Ana's Mac")
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("More than one computer"),
        "{}",
        refused.message
    );
    assert!(refused.message.contains(&lender), "{}", refused.message);
    assert!(p.host.route(Some("run_1"), "Read").is_none());
    let row = p
        .host
        .use_machine(ADA, "run_1", "sess_1", &lender)
        .await
        .unwrap();
    assert_eq!(row.id, lender);
}

#[tokio::test]
async fn a_lent_computer_is_listed_used_and_runs_calls_in_its_folders() {
    let p = pair(false);
    p.lend(&["Read"], &[]).await;

    let rows = p.host.list(ADA, "run_1").await;
    assert_eq!(rows[0].machine, "here");
    assert!(rows[0].current);
    let mac = rows.iter().find(|r| r.machine == "Mac mini").unwrap();
    assert_eq!(mac.status, "online");
    assert_eq!(mac.tools, vec!["Read"]);

    // Not attached yet: nothing routes.
    assert!(p.host.route(Some("run_1"), "Read").is_none());
    let row = p
        .host
        .use_machine(ADA, "run_1", "sess_1", "mac MINI")
        .await
        .unwrap();
    assert!(row.current);
    assert_eq!(p.host.session_note("sess_1").as_deref(), Some("Mac mini"));
    // Only the seven tools follow the attachment.
    assert!(p.host.route(Some("run_1"), "Session").is_none());
    assert!(p.host.route(Some("run_2"), "Read").is_none());

    let answer = p.call("Read", json!({"file_path": "a.txt"})).await.unwrap();
    assert!(answer.success, "{answer:?}");
    let expected = p.root.join("a.txt");
    assert_eq!(
        answer.json["content"],
        format!("read {}", expected.display())
    );
    {
        let seen = p.lender_env.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].acting_for.as_ref().unwrap().is_owner());
        assert_eq!(seen[0].principal_id.as_deref(), Some(ADA));
    }

    // Outside the lent folder, or a tool not lent: refused there.
    let outside = p
        .call("Read", json!({"file_path": "/etc/hosts"}))
        .await
        .unwrap();
    assert_eq!(outside.refused.as_deref(), Some("not_lent"));
    let bash = p.call("Bash", json!({"command": "ls"})).await.unwrap();
    assert_eq!(bash.refused.as_deref(), Some("not_lent"));
    assert_eq!(p.lender_env.seen.lock().unwrap().len(), 1);

    // Back home, and the run's end forgets everything.
    p.host
        .use_machine(ADA, "run_1", "sess_1", "here")
        .await
        .unwrap();
    assert!(p.host.route(Some("run_1"), "Read").is_none());
    assert!(p.host.used_elsewhere(Some("run_1")));
    p.host.forget_run_for_test("run_1");
    assert!(!p.host.used_elsewhere(Some("run_1")));
    assert!(p.host.session_note("sess_1").is_none());

    // The record on the lending computer.
    let log = p.lender.log(10);
    assert_eq!(log.len(), 3);
    assert_eq!(log[0]["outcome"], "ok");
}

#[tokio::test]
async fn a_call_from_a_run_that_is_not_the_owners_is_refused_there() {
    let p = pair(false);
    p.lend(&["Read"], &[]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();
    let to = p.host.route(Some("run_1"), "Read").unwrap();
    let visitor = peko_tools_core::ActingFor::unattributed();
    let answer = p
        .host
        .call(
            &to,
            ADA,
            "run_1",
            "Read",
            json!({"file_path": "a.txt"}),
            &visitor,
            None,
        )
        .await
        .unwrap();
    assert_eq!(answer.refused.as_deref(), Some("refused"));
    assert!(p.lender_env.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn use_of_a_computer_that_lends_nothing_or_is_unknown_is_refused() {
    let p = pair(false);
    p.host.ask_offers(None).await;
    settle().await;
    let not_lent = p
        .host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap_err();
    assert_eq!(not_lent.reason, "not_lent");
    let unknown = p
        .host
        .use_machine(ADA, "run_1", "", "Toaster")
        .await
        .unwrap_err();
    assert_eq!(unknown.reason, "unknown");
    assert!(p.host.route(Some("run_1"), "Read").is_none());
}

#[tokio::test]
async fn withdrawing_takes_it_back_on_the_host_too() {
    let p = pair(false);
    p.lend(&["Read", "Bash"], &[]).await;
    p.lender
        .withdraw(&Withdrawal {
            peko: Some(ADA.into()),
            tools: Some(vec!["Bash".into()]),
            roots: None,
        })
        .await
        .unwrap();
    settle().await;
    let mac = p
        .host
        .list(ADA, "run_1")
        .await
        .into_iter()
        .find(|r| r.machine == "Mac mini")
        .unwrap();
    assert_eq!(mac.tools, vec!["Read"]);

    // From the host, on the lending computer.
    p.host
        .withdraw_on(p.lender.me(), Withdrawal::default())
        .await
        .unwrap();
    settle().await;
    assert!(p.lender.file().read().peko.is_empty());
    let mac = p
        .host
        .list(ADA, "run_1")
        .await
        .into_iter()
        .find(|r| r.machine == "Mac mini")
        .unwrap();
    assert_eq!(mac.status, "lends nothing to you");
}

#[tokio::test]
async fn an_ask_tool_waits_for_the_person_there() {
    let p = pair(false);
    p.lend(&["Read"], &["Read"]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();
    let host = Arc::clone(&p.host);
    let to = host.route(Some("run_1"), "Read").unwrap();
    let waiting = tokio::spawn(async move {
        host.call(
            &to,
            ADA,
            "run_1",
            "Read",
            json!({"file_path": "a.txt"}),
            &Pair::owner(),
            None,
        )
        .await
    });
    settle().await;
    let status = p.lender.status().await;
    let id = status["waiting"][0]["call_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(p.lender_env.seen.lock().unwrap().is_empty());
    p.lender.decide(&id, true).unwrap();
    let answer = waiting.await.unwrap().unwrap();
    assert!(answer.success);

    // Refused.
    let host = Arc::clone(&p.host);
    let to = host.route(Some("run_1"), "Read").unwrap();
    let waiting = tokio::spawn(async move {
        host.call(
            &to,
            ADA,
            "run_1",
            "Read",
            json!({"file_path": "a.txt"}),
            &Pair::owner(),
            None,
        )
        .await
    });
    settle().await;
    let id = p.lender.status().await["waiting"][0]["call_id"]
        .as_str()
        .unwrap()
        .to_string();
    p.lender.decide(&id, false).unwrap();
    let answer = waiting.await.unwrap().unwrap();
    assert_eq!(answer.refused.as_deref(), Some("denied"));
}

#[tokio::test]
async fn stopping_a_call_on_the_host_stops_it_there() {
    let p = pair(true);
    p.lend(&["Read"], &[]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();
    let (stop, abort) = tokio::sync::watch::channel(false);
    let host = Arc::clone(&p.host);
    let to = host.route(Some("run_1"), "Read").unwrap();
    let running = tokio::spawn(async move {
        host.call(
            &to,
            ADA,
            "run_1",
            "Read",
            json!({"file_path": "a.txt"}),
            &Pair::owner(),
            Some(abort),
        )
        .await
    });
    settle().await;
    assert_eq!(p.lender_env.seen.lock().unwrap().len(), 1);
    stop.send(true).unwrap();
    let refusal = running.await.unwrap().unwrap_err();
    assert_eq!(refusal.reason, "stopped");
    settle().await;
    let recent = p.lender.status().await["recent"][0]["state"].clone();
    assert_eq!(recent, "stopped");
}

#[tokio::test]
async fn frames_from_a_computer_not_on_the_list_are_dropped() {
    let p = pair(false);
    let stranger = SigningKey::from_bytes(&[9; 32]);
    let offer = wire::sign(
        &stranger,
        &wire::OfferStatement {
            v: wire::OFFER_VERSION.into(),
            runtime_id: did_of(&stranger),
            recipient: p.host.me().into(),
            name: "Stranger".into(),
            system: "Linux".into(),
            pekos: vec![wire::OfferedTo {
                peko: ADA.into(),
                tools: vec!["Bash".into()],
                roots: vec!["/".into()],
                ask: vec![],
            }],
            hosted: vec![],
            iat: chrono::Utc::now().timestamp(),
        },
    );
    p.host.on_offer(&did_of(&stranger), &offer).await;
    assert!(p.host.offers_heard().is_empty());
}

#[tokio::test]
async fn a_computer_that_does_not_answer_is_offline_and_nothing_runs_here() {
    let p = pair(false);
    p.lend(&["Read"], &[]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();
    // The lending computer goes away: its frames no longer arrive.
    let to = p.host.route(Some("run_1"), "Read").unwrap();
    let gone = Attachment {
        runtime: to.runtime.clone(),
        name: to.name.clone(),
    };
    // The host's frames are taken but never delivered (PekoHub drops a
    // frame to a runtime that is not connected).
    let (tx, _nowhere) = mpsc::channel(8);
    *p.host.tunnel.write().await = Some(TunnelHandle::new(tx));
    let refusal = p
        .host
        .call(
            &gone,
            ADA,
            "run_1",
            "Read",
            json!({"file_path": "a.txt"}),
            &Pair::owner(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(refusal.reason, "offline");
    assert!(
        refusal.message.contains("did not answer"),
        "{}",
        refusal.message
    );
    assert!(p.lender_env.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_withdrawal_stops_the_calls_it_takes_back_and_no_others() {
    let p = pair(true);
    p.lend(&["Read", "Bash"], &["Bash"]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();
    // `Bash` waits for the person there; `Read` runs (and hangs).
    let bash = p.spawn_call("Bash", json!({"command": "ls"}));
    let read = p.spawn_call("Read", json!({"file_path": "a.txt"}));
    settle().await;
    assert_eq!(p.waiting_ids().await.len(), 1);
    assert_eq!(p.lender_env.seen.lock().unwrap().len(), 1);

    // Taking back `Bash` refuses the waiting call; `Read` runs on.
    p.lender
        .withdraw(&Withdrawal {
            peko: Some(ADA.into()),
            tools: Some(vec!["Bash".into()]),
            roots: None,
        })
        .await
        .unwrap();
    let answer = bash.await.unwrap().unwrap();
    assert_eq!(answer.refused.as_deref(), Some("withdrawn"));
    assert!(
        answer.text.contains("before the call ran"),
        "{}",
        answer.text
    );
    assert!(p.waiting_ids().await.is_empty());
    settle().await;
    assert!(!read.is_finished());

    // Taking back the folder stops the running `Read`.
    p.lender
        .withdraw(&Withdrawal {
            peko: Some(ADA.into()),
            tools: None,
            roots: Some(vec![p.root.to_string_lossy().into_owned()]),
        })
        .await
        .unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(2), read)
        .await
        .expect("the running call stops")
        .unwrap()
        .unwrap();
    assert_eq!(answer.refused.as_deref(), Some("withdrawn"));
    assert!(
        answer.text.contains("while the call ran"),
        "{}",
        answer.text
    );
    // Only `Read` ever reached the tool here.
    let seen = p.lender_env.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].tool_name, "Read");
    drop(seen);
    let outcomes: Vec<Value> = p
        .lender
        .log(10)
        .iter()
        .map(|l| l["outcome"].clone())
        .collect();
    assert_eq!(outcomes, vec![json!("withdrawn"), json!("withdrawn")]);
}

#[tokio::test]
async fn an_allowed_call_is_checked_again_before_it_runs() {
    let p = pair(false);
    p.lend(&["Read"], &["Read"]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();

    // `lending.toml` narrowed while the call waited, by hand (no sweep):
    // allowing it then runs nothing.
    let call = p.spawn_call("Read", json!({"file_path": "a.txt"}));
    settle().await;
    let id = p.waiting_ids().await.remove(0);
    p.lender
        .file()
        .withdraw(&Withdrawal {
            peko: Some(ADA.into()),
            tools: Some(vec!["Read".into()]),
            roots: None,
        })
        .unwrap();
    p.lender.decide(&id, true).unwrap();
    let answer = call.await.unwrap().unwrap();
    assert_eq!(answer.refused.as_deref(), Some("withdrawn"));
    assert!(p.lender_env.seen.lock().unwrap().is_empty());

    // The host left the account's device list while the call waited.
    p.lend(&["Read"], &["Read"]).await;
    let call = p.spawn_call("Read", json!({"file_path": "a.txt"}));
    settle().await;
    let id = p.waiting_ids().await.remove(0);
    let host_id = p.host.me().to_string();
    p.lender_env
        .computers
        .lock()
        .unwrap()
        .retain(|(id, _)| *id != host_id);
    p.lender.decide(&id, true).unwrap();
    let answer = call.await.unwrap().unwrap();
    assert_eq!(answer.refused.as_deref(), Some("refused"));
    assert!(answer.text.contains("no longer"), "{}", answer.text);
    assert!(p.lender_env.seen.lock().unwrap().is_empty());
}

fn is_withdraw(m: &TunnelMessage) -> bool {
    matches!(m, TunnelMessage::TunnelLendingWithdraw { .. })
}

#[tokio::test]
async fn a_withdrawal_elsewhere_is_confirmed_only_once_applied_there() {
    let p = pair(false);
    p.lend(&["Read"], &[]).await;
    // Confirmed: by the time `withdraw_on` returns, the file there is
    // already written (no waiting for it).
    p.host
        .withdraw_on(p.lender.me(), Withdrawal::default())
        .await
        .unwrap();
    assert!(p.lender.file().read().peko.is_empty());

    // Lost on the way: not confirmed, and nothing changed there.
    let p = pair_losing(false, is_withdraw);
    p.lend(&["Read"], &[]).await;
    let err = p
        .host
        .withdraw_on(p.lender.me(), Withdrawal::default())
        .await
        .unwrap_err();
    assert!(err.contains("did not confirm"), "{err}");
    assert!(err.contains("Mac mini"), "{err}");
    assert_eq!(p.lender.file().read().peko.len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_withdrawal_that_cannot_be_written_there_is_not_confirmed() {
    use std::os::unix::fs::PermissionsExt as _;
    let p = pair(false);
    p.lend(&["Read"], &[]).await;
    let dir = p.lender.file().path().parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    if std::fs::write(dir.join("probe"), "x").is_ok() {
        // Running as root: the folder cannot be made unwritable.
        return;
    }
    let err = p
        .host
        .withdraw_on(p.lender.me(), Withdrawal::default())
        .await
        .unwrap_err();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(err.contains("could not take it back"), "{err}");
    assert_eq!(p.lender.file().read().peko.len(), 1);
}

fn is_call(m: &TunnelMessage) -> bool {
    matches!(m, TunnelMessage::TunnelToolCall { .. })
}

#[tokio::test]
async fn an_offer_does_not_stand_in_for_a_calls_receipt() {
    // The lending computer is there and keeps offering, but the call
    // never reaches it.
    let p = pair_losing(false, is_call);
    p.lend(&["Read"], &[]).await;
    p.host
        .use_machine(ADA, "run_1", "", "Mac mini")
        .await
        .unwrap();
    let lender = Arc::clone(&p.lender);
    let heartbeat = tokio::spawn(async move {
        loop {
            lender.send_offers().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let refusal = tokio::time::timeout(
        Duration::from_secs(3),
        p.call("Read", json!({"file_path": "a.txt"})),
    )
    .await
    .expect("the host gives up instead of waiting on offers")
    .unwrap_err();
    heartbeat.abort();
    assert_eq!(refusal.reason, "offline");
    assert!(p.lender_env.seen.lock().unwrap().is_empty());
}
