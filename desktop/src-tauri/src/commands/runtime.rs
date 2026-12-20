use serde::{Deserialize, Serialize};
use tauri::State;

use crate::state::{AppState, RuntimeConnection, RuntimeConnectionType, RuntimeStatus};

/// One runtime in `runtime_list`, in the frontend's camelCase
/// (`connectionType`). Sent snake_case, the local engine read as remote
/// with a blank type.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSummary {
    pub id: String,
    pub name: String,
    pub connection_type: String,
    pub status: String,
}

impl From<RuntimeConnection> for RuntimeSummary {
    fn from(conn: RuntimeConnection) -> Self {
        Self {
            id: conn.id,
            name: conn.name,
            connection_type: match conn.connection_type {
                RuntimeConnectionType::Local => "local".to_string(),
                RuntimeConnectionType::Remote => "remote".to_string(),
            },
            status: match conn.status {
                RuntimeStatus::Connected => "connected".to_string(),
                RuntimeStatus::Disconnected => "disconnected".to_string(),
                RuntimeStatus::Connecting => "connecting".to_string(),
                RuntimeStatus::Error => "error".to_string(),
            },
        }
    }
}

/// List all configured runtimes.
#[tauri::command]
pub async fn runtime_list(state: State<'_, AppState>) -> Result<Vec<RuntimeSummary>, String> {
    let runtimes = state.list_runtimes().await;
    Ok(runtimes.into_iter().map(Into::into).collect())
}

/// This computer's runtime DID, as the engine states it. PekoHub lists
/// each of your pekos with the DID of the computer it runs on, so the app
/// knows which listed pekos are this computer's: those are here, or gone,
/// never pekos on another computer.
#[tauri::command]
pub async fn runtime_did() -> Result<String, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .runtime_id()
        .await
        .map_err(|e| format!("runtime_id failed: {e}"))?;
    did_from(&value)
}

fn did_from(value: &serde_json::Value) -> Result<String, String> {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("runtime_id") => value
            .get("did")
            .and_then(|d| d.as_str())
            .filter(|d| !d.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "runtime_id answered no DID".to_string()),
        Some("error") => Err(value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("refused")
            .to_string()),
        other => Err(format!("unexpected response to runtime_id: {other:?}")),
    }
}

/// Where a sign-in stands (runtime ADR-151 D2).
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SignInState {
    /// `signedIn`, `needsCode` or `needsDecision`.
    pub state: String,
    /// The account signing in, its UUID.
    pub account: Option<String>,
    /// Its handle.
    pub handle: Option<String>,
    /// `needsDecision`: how many pekos this folder has.
    pub pekos: Option<u32>,
    /// Runtime ADR-153 `needsApproval`: the number to enter on another
    /// device, the devices that can approve, or why the ask ended.
    pub number: Option<String>,
    pub devices: Vec<SignInDevice>,
    pub ended: Option<String>,
    /// Runtime ADR-151 §8 `startingOver`: when the list is replaced.
    pub due_at: Option<String>,
}

/// One of the account's devices, as a sign-in waiting for approval names
/// it (runtime ADR-153).
#[derive(Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SignInDevice {
    pub name: String,
    pub kind: String,
}

fn sign_in_state_from(value: &serde_json::Value) -> Result<(SignInState, bool), String> {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("account_sign_in_state") => {
            let text = |key: &str| value.get(key).and_then(|v| v.as_str()).map(str::to_string);
            let state = match text("state").as_deref() {
                Some("signed_in") => "signedIn",
                Some("needs_code") => "needsCode",
                Some("needs_decision") => "needsDecision",
                Some("needs_approval") => "needsApproval",
                Some("starting_over") => "startingOver",
                other => {
                    return Err(format!(
                        "the engine answered an unknown sign-in state {other:?}"
                    ))
                }
            };
            Ok((
                SignInState {
                    state: state.to_string(),
                    account: text("account"),
                    handle: text("handle"),
                    pekos: value
                        .get("pekos")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                    number: text("number"),
                    devices: value
                        .get("devices")
                        .cloned()
                        .and_then(|d| serde_json::from_value(d).ok())
                        .unwrap_or_default(),
                    ended: text("ended"),
                    due_at: text("due_at"),
                },
                value.get("restart").and_then(serde_json::Value::as_bool) == Some(true),
            ))
        }
        Some("error") => Err(value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("the engine refused the sign-in")
            .to_string()),
        _ => Err("This engine is too old to sign in from the app. Update Peko.".to_string()),
    }
}

/// The engine paused this folder's pekos and asks to start again once
/// they may run (runtime ADR-151 D7).
fn restart_engine() {
    if let Some(app) = crate::sidecar::current_app_handle() {
        if let Err(e) = crate::sidecar::get(&app).restart() {
            tracing::warn!("could not start the engine again after signing in: {e}");
        }
    }
}

/// Sign this Peko folder in to PekoHub as the account `token` belongs to,
/// adding this computer to the account's devices (runtime ADR-151 D2).
/// `bundle` is the sign-in as the app got it; the engine keeps it once
/// signed in. `bring` answers whether this folder's pekos come along.
#[tauri::command]
pub async fn account_sign_in(
    hub: String,
    token: String,
    bundle: Option<String>,
    bring: bool,
) -> Result<SignInState, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .account_sign_in(&hub, &token, bundle.as_deref(), bring)
        .await
        .map_err(|e| e.to_string())?;
    let (state, restart) = sign_in_state_from(&value)?;
    if restart {
        restart_engine();
    }
    Ok(state)
}

/// Finish a sign-in that waits, with a code from a device already on the
/// account's list (runtime ADR-151 D2).
#[tauri::command]
pub async fn account_sign_in_code(code: String) -> Result<SignInState, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .account_sign_in_code(&code)
        .await
        .map_err(|e| e.to_string())?;
    let (state, restart) = sign_in_state_from(&value)?;
    if restart {
        restart_engine();
    }
    Ok(state)
}

/// Wait for a device already on the list to approve this computer
/// (runtime ADR-153); `again` asks anew with a new number.
#[tauri::command]
pub async fn account_sign_in_wait(again: bool) -> Result<SignInState, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .account_sign_in_wait(again)
        .await
        .map_err(|e| e.to_string())?;
    let (state, restart) = sign_in_state_from(&value)?;
    if restart {
        restart_engine();
    }
    Ok(state)
}

/// Start the account's devices over with this computer as the first
/// (runtime ADR-151 §8 R2).
#[tauri::command]
pub async fn account_sign_in_start_over() -> Result<SignInState, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .account_sign_in_start_over()
        .await
        .map_err(|e| e.to_string())?;
    sign_in_state_from(&value).map(|(state, _)| state)
}

/// Stop the account's reset; on the computer that asked, its sign-in is
/// undone too (runtime ADR-151 §8 R2).
#[tauri::command]
pub async fn device_reset_stop() -> Result<(), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .device_reset_stop()
        .await
        .map_err(|e| e.to_string())?;
    match value.get("type").and_then(|t| t.as_str()) {
        Some("done") => Ok(()),
        _ => Err(engine_error(&value)),
    }
}

/// A new device asking to join the account (runtime ADR-153 D3).
#[derive(Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JoinAsk {
    pub request: String,
    pub name: String,
    pub kind: String,
    #[serde(alias = "asked_at")]
    pub asked_at: String,
}

/// The asks waiting on this computer, and for how many seconds they are
/// paused after numbers that didn't match.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct JoinAsks {
    pub requests: Vec<JoinAsk>,
    pub paused_secs: Option<u64>,
}

fn engine_error(value: &serde_json::Value) -> String {
    value
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or("the engine refused")
        .to_string()
}

/// New devices asking to join this account (runtime ADR-153 D3).
#[tauri::command]
pub async fn device_join_requests() -> Result<JoinAsks, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .device_join_requests()
        .await
        .map_err(|e| e.to_string())?;
    match value.get("type").and_then(|t| t.as_str()) {
        Some("device_join_requests_result") => Ok(JoinAsks {
            requests: value
                .get("requests")
                .cloned()
                .and_then(|r| serde_json::from_value(r).ok())
                .unwrap_or_default(),
            paused_secs: value.get("paused_secs").and_then(serde_json::Value::as_u64),
        }),
        _ => Err(engine_error(&value)),
    }
}

/// Answer a device asking to join: its number, or none for *Not me*. The
/// name of the device that joined (runtime ADR-153 D2).
#[tauri::command]
pub async fn device_join_answer(
    request: String,
    number: Option<String>,
) -> Result<Option<String>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .device_join_answer(&request, number.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    match value.get("type").and_then(|t| t.as_str()) {
        Some("device_join_answered") => Ok(value
            .get("joined")
            .and_then(|j| j.as_str())
            .map(str::to_string)),
        _ => Err(engine_error(&value)),
    }
}

/// Finish a sign-in that waits with the account's recovery key
/// (runtime ADR-151 D3).
#[tauri::command]
pub async fn account_sign_in_recovery(key: String) -> Result<SignInState, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .account_sign_in_recovery(&key)
        .await
        .map_err(|e| e.to_string())?;
    let (state, restart) = sign_in_state_from(&value)?;
    if restart {
        restart_engine();
    }
    Ok(state)
}

/// Make the account's recovery key, replacing the one it had (runtime
/// ADR-151 D3). The key, shown once.
#[tauri::command]
pub async fn recovery_key_make() -> Result<String, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .recovery_key_make()
        .await
        .map_err(|e| e.to_string())?;
    match value.get("type").and_then(|t| t.as_str()) {
        Some("recovery_key_made") => value
            .get("key")
            .and_then(|k| k.as_str())
            .map(str::to_string)
            .ok_or_else(|| "the engine sent no key".to_string()),
        Some("error") => Err(value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("the engine made no key")
            .to_string()),
        other => Err(format!("unexpected answer from the engine: {other:?}")),
    }
}

/// Stop a sign-in that waits for a code (runtime ADR-151 D2).
#[tauri::command]
pub async fn account_sign_in_cancel() -> Result<(), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .account_sign_in_cancel()
        .await
        .map_err(|e| e.to_string())?;
    check_done(&value)
}

/// Sign this folder's person out: their pekos pause until they sign in
/// again (runtime ADR-151 D7). The engine starts again so nothing it
/// started for them keeps running.
#[tauri::command]
pub async fn account_sign_out() -> Result<(), String> {
    super::community_live::stop();
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client.account_sign_out().await.map_err(|e| e.to_string())?;
    check_done(&value)?;
    restart_engine();
    Ok(())
}

fn check_done(value: &serde_json::Value) -> Result<(), String> {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("done") => Ok(()),
        Some("error") => Err(value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("the engine refused")
            .to_string()),
        other => Err(format!("unexpected answer from the engine: {other:?}")),
    }
}

/// The PekoHub account this computer's person (the runtime's local
/// user) is linked to (runtime ADR-081 D3). A peko owned by
/// `user:hub:<id>` is theirs as much as one owned by `user:local`.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalUserAccount {
    /// The account's UUID.
    pub id: String,
    /// Its name as PekoHub gave it at registration.
    pub name: Option<String>,
    /// Its person signed out here: their pekos are paused until they sign
    /// in again (runtime ADR-151 D7).
    pub signed_out: bool,
}

/// The local user's linked PekoHub account, or `None` when the runtime
/// isn't registered (or predates reporting it).
#[tauri::command]
pub async fn local_user_account() -> Result<Option<LocalUserAccount>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let status = client
        .tunnel_status()
        .await
        .map_err(|e| format!("tunnel_status failed: {e}"))?;
    Ok(local_user_account_from(&status))
}

fn local_user_account_from(status: &serde_json::Value) -> Option<LocalUserAccount> {
    let text = |key: &str| {
        status
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(LocalUserAccount {
        id: text("account")?,
        name: text("account_name"),
        signed_out: status
            .get("signed_out")
            .and_then(serde_json::Value::as_bool)
            == Some(true),
    })
}

/// What this computer's person is called, and their PekoHub handle
/// (runtime ADR-124), with their profile's picture and bio here.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalPerson {
    /// Their PekoHub name once signed in, else the name they chose here,
    /// else their login name. `None` from a runtime too old to say.
    pub name: Option<String>,
    /// Their PekoHub handle, while signed in.
    pub handle: Option<String>,
    /// Their picture here: a garden preset or `img:<hash>`.
    pub avatar: Option<String>,
    /// Whether they chose it (not the preset picked at random).
    pub avatar_chosen: bool,
    /// The bio they wrote here.
    pub bio: Option<String>,
}

#[tauri::command]
pub async fn local_person() -> Result<LocalPerson, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let status = client
        .tunnel_status()
        .await
        .map_err(|e| format!("tunnel_status failed: {e}"))?;
    Ok(person_from(&status))
}

/// Set what this computer's person is called (runtime `person_name_set`).
/// Signed in, PekoHub takes it first and may refuse it.
#[tauri::command]
pub async fn person_name_set(name: String) -> Result<(), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .person_name_set(&name)
        .await
        .map_err(|e| format!("person_name_set failed: {e}"))?;
    done_or(value, "the runtime did not take the name")
}

/// Set the bio and picture of this computer's person's profile here
/// (runtime `person_profile_set`). Signed in, the app edits their PekoHub
/// profile instead.
#[tauri::command]
pub async fn person_profile_set(bio: Option<String>, avatar: Option<String>) -> Result<(), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .person_profile_set(bio.as_deref(), avatar.as_deref())
        .await
        .map_err(|e| format!("person_profile_set failed: {e}"))?;
    done_or(value, "the runtime did not take your profile")
}

/// Make `image` (standard base64 of the cropped picture) this computer's
/// person's own picture here (runtime `person_avatar_set`).
#[tauri::command]
pub async fn person_avatar_set(image: String) -> Result<(), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .person_avatar_set(&image)
        .await
        .map_err(|e| format!("person_avatar_set failed: {e}"))?;
    done_or(value, "the runtime did not take the picture")
}

/// `Ok` for a runtime's `done`, its message for an `error`, else that it
/// is too old.
fn done_or(value: serde_json::Value, refused: &str) -> Result<(), String> {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("done") => Ok(()),
        Some("error") => Err(value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or(refused)
            .to_string()),
        _ => Err("This runtime is too old for this. Update Peko.".to_string()),
    }
}

fn person_from(status: &serde_json::Value) -> LocalPerson {
    let text = |key: &str| {
        status
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    LocalPerson {
        name: text("person_name").or_else(|| text("account_name")),
        handle: text("person_handle"),
        avatar: text("person_avatar"),
        avatar_chosen: status
            .get("person_avatar_chosen")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        // Lines kept; only the ends are trimmed.
        bio: text("person_bio"),
    }
}

/// What removing this computer came to (runtime ADR-152 D3).
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubDisconnect {
    /// The computer is removed.
    pub done: bool,
    /// Messages to pekos on other computers not delivered yet; nothing
    /// changed. Removing anyway loses them.
    pub unsent: Option<u32>,
    /// Pekos that went local-only on the way.
    pub local_only: Vec<String>,
}

/// Remove this computer from its person's account, in one action (runtime
/// ADR-152 D3, D8): off their device list, its pekos local-only, off
/// PekoHub, and the sign-in forgotten here. It works when PekoHub already
/// forgot the computer. With messages still undelivered nothing changes
/// and `unsent` says how many, unless `discard_unsent`.
#[tauri::command]
pub async fn computer_remove(hub: String, discard_unsent: bool) -> Result<HubDisconnect, String> {
    let http = reqwest::Client::new();
    // Needed only when PekoHub must be asked outright (the list's last
    // device); the engine says so if it is.
    let token = crate::clients::hub_auth::access_token(&http, hub.trim_end_matches('/')).await;
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let answer = client
        .computer_remove(token.as_deref(), discard_unsent)
        .await
        .map_err(|e| format!("computer_remove failed: {e}"))?;
    removal_outcome(&answer)
}

/// The runtime's refusal, if `answer` is one.
fn refusal(answer: &serde_json::Value) -> Option<&str> {
    (answer.get("type").and_then(|t| t.as_str()) == Some("error")).then(|| {
        answer
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("refused")
    })
}

fn removal_outcome(answer: &serde_json::Value) -> Result<HubDisconnect, String> {
    match refusal(answer) {
        None => Ok(HubDisconnect {
            done: true,
            unsent: None,
            local_only: answer
                .get("local_only")
                .and_then(|l| l.as_array())
                .into_iter()
                .flatten()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect(),
        }),
        Some(message) if message.contains("have not been delivered yet") => {
            let count = message
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(1);
            Ok(HubDisconnect {
                done: false,
                unsent: Some(count),
                local_only: Vec::new(),
            })
        }
        Some(message) => Err(message.to_string()),
    }
}

/// Add a new remote runtime connection.
#[tauri::command]
pub async fn runtime_add(
    state: State<'_, AppState>,
    id: String,
    name: String,
    pekohub_url: Option<String>,
) -> Result<RuntimeSummary, String> {
    let conn = RuntimeConnection {
        id: id.clone(),
        name,
        connection_type: RuntimeConnectionType::Remote,
        status: RuntimeStatus::Connecting,
        ipc_path: None,
        pekohub_url,
    };
    state.set_runtime(conn.clone()).await;

    // Attempt a quick health check via pekohub
    match state.pekohub_client.system_status(&id).await {
        Ok(_) => {
            let mut updated = conn;
            updated.status = RuntimeStatus::Connected;
            state.set_runtime(updated.clone()).await;
            Ok(updated.into())
        }
        Err(e) => {
            let mut updated = conn;
            updated.status = RuntimeStatus::Error;
            state.set_runtime(updated.clone()).await;
            Err(format!(
                "Failed to connect to remote runtime '{}': {}",
                id, e
            ))
        }
    }
}

/// Remove a runtime connection.
#[tauri::command]
pub async fn runtime_remove(state: State<'_, AppState>, id: String) -> Result<(), String> {
    if id == "local" {
        return Err("Cannot remove the local runtime".to_string());
    }
    state.remove_runtime(&id).await;
    Ok(())
}

/// Reconnect / refresh status for a runtime.
#[tauri::command]
pub async fn runtime_reconnect(
    state: State<'_, AppState>,
    id: String,
) -> Result<RuntimeSummary, String> {
    let mut conn = state
        .get_runtime(&id)
        .await
        .ok_or_else(|| format!("Runtime '{}' not found", id))?;

    conn.status = RuntimeStatus::Connecting;
    state.set_runtime(conn.clone()).await;

    let result: Result<(), String> = match conn.connection_type {
        RuntimeConnectionType::Local => {
            state.check_local_runtime().await.map_err(|e| e.to_string())
        }
        RuntimeConnectionType::Remote => state
            .pekohub_client
            .system_status(&conn.id)
            .await
            .map(|_| ()),
    };

    match result {
        Ok(()) => {
            conn.status = RuntimeStatus::Connected;
        }
        Err(_) => {
            conn.status = RuntimeStatus::Disconnected;
        }
    }

    state.set_runtime(conn.clone()).await;
    Ok(conn.into())
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_runtime_did_is_read_from_the_engine_answer() {
        let ok = serde_json::json!({"type": "runtime_id", "request_id": 1, "did": "did:key:zMac"});
        assert_eq!(super::did_from(&ok).unwrap(), "did:key:zMac");
        let empty = serde_json::json!({"type": "runtime_id", "request_id": 1, "did": ""});
        assert!(super::did_from(&empty).is_err());
        let refused = serde_json::json!({"type": "error", "request_id": 1, "message": "no"});
        assert_eq!(super::did_from(&refused).unwrap_err(), "no");
    }

    #[test]
    fn removing_reports_unsent_messages_or_finishes() {
        let done =
            serde_json::json!({"type": "computer_removed", "request_id": 1, "local_only": ["ada"]});
        assert_eq!(
            removal_outcome(&done).unwrap(),
            HubDisconnect {
                done: true,
                unsent: None,
                local_only: vec!["ada".into()]
            }
        );
        let unsent = serde_json::json!({
            "type": "error",
            "message": "3 message(s) to pekos on other computers have not been delivered yet. Unregistering deletes …",
        });
        assert_eq!(
            removal_outcome(&unsent).unwrap(),
            HubDisconnect {
                done: false,
                unsent: Some(3),
                local_only: vec![]
            }
        );
        let other = serde_json::json!({"type": "error", "message": "PekoHub refused to unregister the runtime: HTTP 401"});
        assert!(removal_outcome(&other).unwrap_err().contains("HTTP 401"));
    }

    use super::*;

    fn test_state() -> AppState {
        AppState::new(crate::clients::pekohub::PekohubClient::new())
    }

    // Helper to wrap AppState in a fake Tauri State for testing.
    // Safety: we only use this in tests and never drop the reference early.
    fn fake_state(state: &AppState) -> State<'_, AppState> {
        // tauri::State is a transparent wrapper around &T, so we can transmute.
        unsafe { std::mem::transmute(state) }
    }

    #[tokio::test]
    async fn test_runtime_list_returns_all() {
        let state = test_state();
        state
            .set_runtime(RuntimeConnection {
                id: "local".to_string(),
                name: "Local".to_string(),
                connection_type: RuntimeConnectionType::Local,
                status: RuntimeStatus::Connected,
                ipc_path: None,
                pekohub_url: None,
            })
            .await;
        state
            .set_runtime(RuntimeConnection {
                id: "remote-1".to_string(),
                name: "Remote".to_string(),
                connection_type: RuntimeConnectionType::Remote,
                status: RuntimeStatus::Disconnected,
                ipc_path: None,
                pekohub_url: Some("https://hub.example.com".to_string()),
            })
            .await;

        let list = runtime_list(fake_state(&state)).await.unwrap();
        assert_eq!(list.len(), 2);
        let ids: Vec<String> = list.iter().map(|r| r.id.clone()).collect();
        assert!(ids.contains(&"local".to_string()));
        assert!(ids.contains(&"remote-1".to_string()));
    }

    #[tokio::test]
    async fn test_runtime_remove_blocks_local() {
        let state = test_state();
        let result = runtime_remove(fake_state(&state), "local".to_string()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Cannot remove"));
    }

    #[tokio::test]
    async fn test_runtime_remove_deletes_remote() {
        let state = test_state();
        state
            .set_runtime(RuntimeConnection {
                id: "remote-1".to_string(),
                name: "Remote".to_string(),
                connection_type: RuntimeConnectionType::Remote,
                status: RuntimeStatus::Connected,
                ipc_path: None,
                pekohub_url: None,
            })
            .await;

        let result = runtime_remove(fake_state(&state), "remote-1".to_string()).await;
        assert!(result.is_ok());
        assert!(state.get_runtime("remote-1").await.is_none());
    }

    #[tokio::test]
    async fn test_runtime_rename_updates_name() {
        let state = test_state();
        state
            .set_runtime(RuntimeConnection {
                id: "local".to_string(),
                name: "Old Name".to_string(),
                connection_type: RuntimeConnectionType::Local,
                status: RuntimeStatus::Connected,
                ipc_path: None,
                pekohub_url: None,
            })
            .await;

        let summary = runtime_rename(
            fake_state(&state),
            "local".to_string(),
            "New Name".to_string(),
        )
        .await
        .unwrap();
        assert_eq!(summary.name, "New Name");
        let fetched = state.get_runtime("local").await.unwrap();
        assert_eq!(fetched.name, "New Name");
    }

    #[tokio::test]
    async fn test_runtime_rename_not_found() {
        let state = test_state();
        let result =
            runtime_rename(fake_state(&state), "missing".to_string(), "X".to_string()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found"));
    }

    #[test]
    fn test_runtime_summary_from_local_connected() {
        let conn = RuntimeConnection {
            id: "local".to_string(),
            name: "Local".to_string(),
            connection_type: RuntimeConnectionType::Local,
            status: RuntimeStatus::Connected,
            ipc_path: None,
            pekohub_url: None,
        };
        let summary: RuntimeSummary = conn.into();
        assert_eq!(summary.id, "local");
        assert_eq!(summary.connection_type, "local");
        let wire = serde_json::to_value(&summary).unwrap();
        assert_eq!(
            wire["connectionType"], "local",
            "the frontend reads camelCase"
        );
        assert_eq!(summary.status, "connected");
    }

    #[test]
    fn test_runtime_summary_from_remote_error() {
        let conn = RuntimeConnection {
            id: "r1".to_string(),
            name: "Remote".to_string(),
            connection_type: RuntimeConnectionType::Remote,
            status: RuntimeStatus::Error,
            ipc_path: None,
            pekohub_url: None,
        };
        let summary: RuntimeSummary = conn.into();
        assert_eq!(summary.connection_type, "remote");
        assert_eq!(summary.status, "error");
    }
}

/// Update the display name of a runtime.
#[tauri::command]
pub async fn runtime_rename(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<RuntimeSummary, String> {
    let mut conn = state
        .get_runtime(&id)
        .await
        .ok_or_else(|| format!("Runtime '{}' not found", id))?;
    conn.name = name;
    state.set_runtime(conn.clone()).await;
    Ok(conn.into())
}

#[cfg(test)]
mod hub_registration_tests {
    use super::*;

    #[test]
    fn sign_in_answers_map_to_states() {
        let waiting = serde_json::json!({
            "type": "account_sign_in_state", "state": "needs_code",
            "account": "acct", "handle": "miz",
        });
        let (state, restart) = sign_in_state_from(&waiting).unwrap();
        assert_eq!(state.state, "needsCode");
        assert_eq!(state.handle.as_deref(), Some("miz"));
        assert!(!restart);
        let ask = serde_json::json!({"type": "account_sign_in_state", "state": "needs_decision", "pekos": 3});
        assert_eq!(sign_in_state_from(&ask).unwrap().0.pekos, Some(3));
        let done = serde_json::json!({"type": "account_sign_in_state", "state": "signed_in", "restart": true});
        assert!(sign_in_state_from(&done).unwrap().1);
        let refused = serde_json::json!({"type": "error", "message": "[other_account] This Peko folder belongs to @rlsn."});
        assert!(sign_in_state_from(&refused).unwrap_err().contains("@rlsn"));
    }

    #[test]
    fn tunnel_status_maps_to_the_linked_account() {
        let linked = serde_json::json!({
            "type": "tunnel_status",
            "connected": true,
            "account": "0b6c7a4e-0000-4000-8000-000000000000",
            "account_name": "Alice",
        });
        assert_eq!(
            local_user_account_from(&linked),
            Some(LocalUserAccount {
                id: "0b6c7a4e-0000-4000-8000-000000000000".into(),
                name: Some("Alice".into()),
                signed_out: false,
            })
        );
        // ADR-151 D7: her pekos are paused while she is signed out.
        let paused =
            serde_json::json!({"type": "tunnel_status", "account": "acct", "signed_out": true});
        assert!(local_user_account_from(&paused).unwrap().signed_out);
        let unnamed = serde_json::json!({"type": "tunnel_status", "account": "acct"});
        assert_eq!(local_user_account_from(&unnamed).unwrap().name, None);
        // Unregistered, or a daemon that predates the field.
        let none = serde_json::json!({"type": "tunnel_status", "connected": false});
        assert_eq!(local_user_account_from(&none), None);
    }

    #[test]
    fn the_person_is_named_signed_in_or_not() {
        let signed_out = serde_json::json!({"type": "tunnel_status", "person_name": "maya"});
        assert_eq!(
            person_from(&signed_out),
            LocalPerson {
                name: Some("maya".into()),
                ..Default::default()
            }
        );
        let signed_in = serde_json::json!({
            "type": "tunnel_status",
            "account": "acct",
            "account_name": "Maya Lin",
            "person_name": "Maya Lin",
            "person_handle": "maya",
        });
        assert_eq!(
            person_from(&signed_in),
            LocalPerson {
                name: Some("Maya Lin".into()),
                handle: Some("maya".into()),
                ..Default::default()
            }
        );
        // A runtime that predates `person_name`.
        let older = serde_json::json!({"type": "tunnel_status", "account_name": "Maya Lin"});
        assert_eq!(person_from(&older).name.as_deref(), Some("Maya Lin"));
        let nameless = serde_json::json!({"type": "tunnel_status", "person_name": "  "});
        assert_eq!(person_from(&nameless).name, None);
    }

    #[test]
    fn the_person_has_a_picture_and_a_bio_here() {
        let status = serde_json::json!({
            "type": "tunnel_status",
            "person_name": "maya",
            "person_avatar": "garden:fern",
            "person_avatar_chosen": true,
            "person_bio": "Makes seeds.\nAnd tea.",
        });
        let person = person_from(&status);
        assert_eq!(person.avatar.as_deref(), Some("garden:fern"));
        assert!(person.avatar_chosen);
        assert_eq!(person.bio.as_deref(), Some("Makes seeds.\nAnd tea."));
        // A runtime that predates them.
        let older = person_from(&serde_json::json!({"type": "tunnel_status"}));
        assert_eq!(
            (older.avatar, older.avatar_chosen, older.bio),
            (None, false, None)
        );
    }
}
