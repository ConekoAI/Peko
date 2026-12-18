//! Notes on messages that only you see, and a peko of yours sitting in
//! on a conversation (runtime ADR-155).
//!
//! A note (the engine's "annotation") is a short text on one message,
//! written by one of your pekos or by you. It is kept on this computer
//! and never sent to the other people in the conversation. A peko that
//! sits in reads the conversation as messages arrive and writes notes; it
//! is not a member and posts nothing there. The window reads and writes
//! both through the engine; it learns of changes from the read state
//! (`device::read_state`: `annotations_rev`, `sit_in`).

use crate::ipc::AnnotationChange;

/// One note on a message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    /// `ann_…`.
    pub id: String,
    /// The `msg_id` of the message it is on.
    pub on: String,
    /// A few words saying what it is ("English"); none when empty.
    pub label: Option<String>,
    pub text: String,
    /// Who wrote it: a peko (`principal:local:<id>`) or you (`user:local:local`).
    pub by: String,
    /// Its author's name, when the engine knows it.
    pub by_name: Option<String>,
    /// When it was written (RFC 3339).
    pub at: String,
}

/// A conversation's notes, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    /// Goes up on every change; the read state carries the newest.
    pub rev: u64,
    pub annotations: Vec<Annotation>,
}

/// What a write or a removal did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotated {
    pub rev: u64,
    /// The note as stored.
    pub annotation: Option<Annotation>,
    /// The note that was removed.
    pub removed: Option<Annotation>,
}

/// Who sits in on a conversation, and how.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SitIn {
    /// The peko sitting in; none when no one does.
    pub peko: Option<SitInPeko>,
    /// `others`, `all`, or `off` when no one sits in.
    pub on: String,
    /// Your words for what it does here; empty when you gave none.
    pub brief: String,
}

/// The peko sitting in.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SitInPeko {
    pub local_id: String,
    pub name: String,
}

/// The engine's refusal as a sentence: its `[code]` is for programs.
fn refusal_of(value: &serde_json::Value) -> Option<String> {
    (value.get("type").and_then(|t| t.as_str()) == Some("error")).then(|| {
        let message = value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("refused");
        match message.strip_prefix('[').and_then(|m| m.split_once("] ")) {
            Some((_, rest)) => rest.to_string(),
            None => message.to_string(),
        }
    })
}

fn text(row: &serde_json::Value, key: &str) -> Option<String> {
    row.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn annotation_from(row: &serde_json::Value) -> Option<Annotation> {
    Some(Annotation {
        id: text(row, "id")?,
        on: text(row, "on")?,
        label: text(row, "label").filter(|l| !l.is_empty()),
        text: text(row, "text").unwrap_or_default(),
        by: text(row, "by")?,
        by_name: text(row, "by_name"),
        at: text(row, "at").unwrap_or_default(),
    })
}

fn rev_of(value: &serde_json::Value) -> u64 {
    value.get("rev").and_then(|v| v.as_u64()).unwrap_or(0)
}

fn annotations_from(value: &serde_json::Value) -> Result<Annotations, String> {
    if let Some(message) = refusal_of(value) {
        return Err(message);
    }
    Ok(Annotations {
        rev: rev_of(value),
        annotations: value
            .get("annotations")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(annotation_from)
            .collect(),
    })
}

fn annotated_from(value: &serde_json::Value) -> Result<Annotated, String> {
    if let Some(message) = refusal_of(value) {
        return Err(message);
    }
    Ok(Annotated {
        rev: rev_of(value),
        annotation: value.get("annotation").and_then(annotation_from),
        removed: value.get("removed").and_then(annotation_from),
    })
}

fn sit_in_from(value: &serde_json::Value) -> Result<SitIn, String> {
    if let Some(message) = refusal_of(value) {
        return Err(message);
    }
    Ok(SitIn {
        peko: value.get("peko").and_then(|peko| {
            Some(SitInPeko {
                local_id: text(peko, "local_id")?,
                name: text(peko, "name")?,
            })
        }),
        on: text(value, "on").unwrap_or_else(|| "off".into()),
        brief: text(value, "brief").unwrap_or_default(),
    })
}

async fn client() -> Result<crate::ipc::IpcClient, String> {
    crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))
}

/// The notes on a conversation's messages.
#[tauri::command]
pub async fn channel_annotations(channel_id: String) -> Result<Annotations, String> {
    let value = client()
        .await?
        .channel_annotations(channel_id.trim())
        .await
        .map_err(|e| format!("channel_annotations failed: {e}"))?;
    annotations_from(&value)
}

/// Write a note of your own on the message `on`, or remove a note: with
/// `remove` and `id` anyone's, with `remove`, `on` and `label` your own.
#[tauri::command]
pub async fn channel_annotate(
    channel_id: String,
    on: Option<String>,
    label: Option<String>,
    text: Option<String>,
    remove: Option<bool>,
    id: Option<String>,
) -> Result<Annotated, String> {
    let change = AnnotationChange {
        on,
        label,
        text,
        remove: remove.unwrap_or(false),
        id,
    };
    let value = client()
        .await?
        .channel_annotate(channel_id.trim(), &change)
        .await
        .map_err(|e| format!("channel_annotate failed: {e}"))?;
    annotated_from(&value)
}

/// Which of your pekos sits in on a conversation, and your words for it.
#[tauri::command]
pub async fn channel_sit_in(channel_id: String) -> Result<SitIn, String> {
    let value = client()
        .await?
        .channel_sit_in(channel_id.trim())
        .await
        .map_err(|e| format!("channel_sit_in failed: {e}"))?;
    sit_in_from(&value)
}

/// Have a peko sit in on a conversation (`on`: `others` or `all`), change
/// how it does, or end it (`off`). Without `principal` it is the peko
/// already sitting in; without `brief` your stored words are kept.
#[tauri::command]
pub async fn channel_sit_in_set(
    channel_id: String,
    principal: Option<String>,
    on: String,
    brief: Option<String>,
) -> Result<SitIn, String> {
    let value = client()
        .await?
        .channel_sit_in_set(
            channel_id.trim(),
            principal
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty()),
            on.trim(),
            brief.as_deref(),
        )
        .await
        .map_err(|e| format!("channel_sit_in_set failed: {e}"))?;
    sit_in_from(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_conversations_notes() {
        let value = serde_json::json!({"type": "channel_annotations_result", "request_id": 1,
        "channel": "dm_aa", "rev": 3, "annotations": [
            {"id": "ann_1", "on": "msg_1", "label": "English", "text": "Hello",
             "by": "principal:local:prin_x", "by_name": "Ada", "at": "2026-12-16T10:00:00+00:00"},
            {"id": "ann_2", "on": "msg_1", "text": "Ask Jun about Friday",
             "by": "user:local:local", "at": "2026-12-16T10:01:00+00:00"},
        ]});
        let notes = annotations_from(&value).unwrap();
        assert_eq!(notes.rev, 3);
        assert_eq!(notes.annotations.len(), 2);
        assert_eq!(notes.annotations[0].label.as_deref(), Some("English"));
        assert_eq!(notes.annotations[0].by_name.as_deref(), Some("Ada"));
        assert_eq!(
            (
                notes.annotations[1].label.clone(),
                notes.annotations[1].by_name.clone()
            ),
            (None, None)
        );
        let json = serde_json::to_value(&notes.annotations[0]).unwrap();
        assert_eq!(json["byName"], "Ada");
    }

    #[test]
    fn reads_what_a_write_and_a_removal_did() {
        let written = serde_json::json!({"type": "channel_annotated", "request_id": 1,
            "channel": "dm_aa", "rev": 4, "annotation":
                {"id": "ann_3", "on": "msg_2", "text": "Mine", "by": "user:local:local",
                 "at": "2026-12-16T10:02:00+00:00"}});
        let done = annotated_from(&written).unwrap();
        assert_eq!(done.rev, 4);
        assert_eq!(done.annotation.unwrap().id, "ann_3");
        assert!(done.removed.is_none());

        let removed = serde_json::json!({"type": "channel_annotated", "request_id": 1,
            "channel": "dm_aa", "rev": 5, "removed":
                {"id": "ann_3", "on": "msg_2", "text": "Mine", "by": "user:local:local",
                 "at": "2026-12-16T10:02:00+00:00"}});
        let done = annotated_from(&removed).unwrap();
        assert_eq!(done.removed.unwrap().id, "ann_3");
        assert!(done.annotation.is_none());
    }

    #[test]
    fn reads_who_sits_in() {
        let value = serde_json::json!({"type": "channel_sit_in_result", "request_id": 1,
            "channel": "dm_aa", "peko": {"local_id": "prin_x", "name": "ada"},
            "on": "others", "brief": "Translate what Jun writes into English."});
        let sit = sit_in_from(&value).unwrap();
        assert_eq!(sit.peko.as_ref().unwrap().name, "ada");
        assert_eq!(sit.on, "others");
        assert!(sit.brief.starts_with("Translate"));

        let none = serde_json::json!({"type": "channel_sit_in_result", "request_id": 1,
            "channel": "dm_aa", "on": "off", "brief": ""});
        let sit = sit_in_from(&none).unwrap();
        assert_eq!((sit.peko, sit.on.as_str()), (None, "off"));
        let json = serde_json::to_value(sit_in_from(&value).unwrap()).unwrap();
        assert_eq!(json["peko"]["localId"], "prin_x");
    }

    #[test]
    fn a_refusal_is_its_sentence() {
        let value = serde_json::json!({"type": "error", "request_id": 1,
            "message": "[member] `ada` is a member of this conversation; a member does not sit in."});
        assert_eq!(
            sit_in_from(&value).unwrap_err(),
            "`ada` is a member of this conversation; a member does not sit in."
        );
        assert_eq!(
            annotations_from(&value).unwrap_err().chars().next(),
            Some('`')
        );
    }
}
