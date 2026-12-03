//! Scheduled messages: a message you wrote now, which the engine sends
//! later, to a peko or a group, exactly as if you had sent it then.
//! The engine keeps them (and its own copy of their files), so a message
//! whose time came while the engine was off is sent when it starts.
//! This computer's engine only.

use serde::{Deserialize, Serialize};

/// Where a scheduled message goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduledTarget {
    Peko { name: String },
    Channel { channel: String },
}

/// A message waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledMessage {
    pub id: String,
    pub target: ScheduledTarget,
    pub text: String,
    /// The engine's copies of the files, as paths on this computer.
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    /// RFC 3339.
    pub deliver_at: String,
    pub created_at: String,
    /// Why it could not be sent when its time came.
    #[serde(default)]
    pub error: Option<String>,
}

async fn client() -> Result<crate::ipc::IpcClient, String> {
    crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))
}

/// The engine's reason, when it refused, without the `[kind]` it leads with.
fn refusal(value: &serde_json::Value) -> Option<String> {
    crate::ipc::is_error_response(value).then(|| {
        let message = value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("The engine refused.");
        let reason = message
            .strip_prefix('[')
            .and_then(|rest| rest.split_once("] "))
            .map_or(message, |(_, reason)| reason);
        reason.to_string()
    })
}

fn message_from(value: &serde_json::Value) -> Result<ScheduledMessage, String> {
    serde_json::from_value(value.clone()).map_err(|e| format!("Unexpected answer: {e}"))
}

#[tauri::command]
pub async fn scheduled_add(
    target: ScheduledTarget,
    text: String,
    deliver_at: String,
    attachments: Option<Vec<String>>,
    model: Option<String>,
    reply_to: Option<String>,
) -> Result<ScheduledMessage, String> {
    let target = serde_json::to_value(&target).map_err(|e| e.to_string())?;
    let value = client()
        .await?
        .scheduled_add(
            &target,
            &text,
            &deliver_at,
            &attachments.unwrap_or_default(),
            model.as_deref(),
            reply_to.as_deref(),
        )
        .await
        .map_err(|e| format!("Couldn't schedule the message: {e}"))?;
    if let Some(reason) = refusal(&value) {
        return Err(reason);
    }
    message_from(&value["message"])
}

#[tauri::command]
pub async fn scheduled_list() -> Result<Vec<ScheduledMessage>, String> {
    let value = client()
        .await?
        .scheduled_list()
        .await
        .map_err(|e| format!("Couldn't read the scheduled messages: {e}"))?;
    if let Some(reason) = refusal(&value) {
        return Err(reason);
    }
    value["messages"].as_array().map_or_else(
        || Ok(Vec::new()),
        |all| all.iter().map(message_from).collect(),
    )
}

/// Change what a waiting message says, when it is sent, or both.
#[tauri::command]
pub async fn scheduled_update(
    id: String,
    text: Option<String>,
    deliver_at: Option<String>,
) -> Result<ScheduledMessage, String> {
    let value = client()
        .await?
        .scheduled_update(&id, text.as_deref(), deliver_at.as_deref())
        .await
        .map_err(|e| format!("Couldn't change the scheduled message: {e}"))?;
    if let Some(reason) = refusal(&value) {
        return Err(reason);
    }
    message_from(&value["message"])
}

#[tauri::command]
pub async fn scheduled_cancel(id: String) -> Result<(), String> {
    let value = client()
        .await?
        .scheduled_cancel(&id)
        .await
        .map_err(|e| format!("Couldn't remove the scheduled message: {e}"))?;
    refusal(&value).map_or(Ok(()), Err)
}

#[tauri::command]
pub async fn scheduled_send_now(id: String) -> Result<(), String> {
    let value = client()
        .await?
        .scheduled_send_now(&id)
        .await
        .map_err(|e| format!("Couldn't send the message: {e}"))?;
    refusal(&value).map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_waiting_message_as_the_engine_sends_it() {
        // The engine leaves out what is empty.
        let message = message_from(&json!({
            "id": "a1",
            "target": {"kind": "peko", "name": "mochi"},
            "text": "good morning",
            "deliver_at": "2026-12-04T09:00:00Z",
            "created_at": "2026-12-03T18:00:00Z",
        }))
        .unwrap();
        assert_eq!(
            message.target,
            ScheduledTarget::Peko {
                name: "mochi".into()
            }
        );
        assert!(message.attachments.is_empty());
        assert_eq!(message.error, None);

        let failed = message_from(&json!({
            "id": "a2",
            "target": {"kind": "channel", "channel": "group:abc"},
            "text": "",
            "attachments": ["C:/peko/runtime/scheduled/files/a2/0/notes.txt"],
            "deliver_at": "2026-12-04T09:00:00Z",
            "created_at": "2026-12-03T18:00:00Z",
            "error": "channel post failed: not a member",
        }))
        .unwrap();
        assert_eq!(failed.attachments.len(), 1);
        assert!(failed.error.is_some());
    }

    #[test]
    fn a_refusal_reads_without_its_kind() {
        let refused = json!({
            "type": "error",
            "request_id": 1,
            "message": "[invalid] that time has already passed",
        });
        assert_eq!(
            refusal(&refused).as_deref(),
            Some("that time has already passed")
        );
        let plain = json!({"type": "error", "request_id": 1, "message": "Peko 'x' not found"});
        assert_eq!(refusal(&plain).as_deref(), Some("Peko 'x' not found"));
        let done = json!({"type": "done", "request_id": 1, "success": true});
        assert_eq!(refusal(&done), None);
    }
}
