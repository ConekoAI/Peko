//! A peko's picture, drawn through the engine (ADR-137 D4): the webview
//! loads no image from another host, so the engine finds the bytes (this
//! computer's pekos, its cache, the peko's computer, PekoHub's copy) and
//! the app gets a `data:` URL.

use serde::Deserialize;

/// Where the picture named `hash` may be found.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarGetRequest {
    pub hash: String,
    /// A peko on this computer.
    pub name: Option<String>,
    /// A peko elsewhere: its signing DID, its computer, its PekoHub ID.
    pub principal_did: Option<String>,
    pub runtime_id: Option<String>,
    pub hub_id: Option<String>,
    /// PekoHub's copy may stand in (a public peko).
    #[serde(default)]
    pub public: bool,
}

/// The picture as a `data:` URL; `None` when it can't be had now (the app
/// draws initials).
#[tauri::command]
pub async fn avatar_get(req: AvatarGetRequest) -> Result<Option<String>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .avatar_get(
            &req.hash,
            req.name.as_deref(),
            req.principal_did.as_deref(),
            req.runtime_id.as_deref(),
            req.hub_id.as_deref(),
            req.public,
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(picture_of(&value)
        .map(|(content_type, image)| format!("data:{content_type};base64,{image}")))
}

/// `(content_type, base64)` of an `avatar_picture` answer.
pub(crate) fn picture_of(value: &serde_json::Value) -> Option<(String, String)> {
    if value.get("type").and_then(|v| v.as_str()) != Some("avatar_picture") {
        return None;
    }
    let content_type = value.get("content_type")?.as_str()?;
    if content_type != "image/png" && content_type != "image/jpeg" {
        return None;
    }
    let image = value.get("image")?.as_str()?;
    Some((content_type.to_string(), image.to_string()))
}

/// The engine's error message, for an answer that is one.
pub(crate) fn error_of(value: &serde_json::Value) -> Option<String> {
    (value.get("type").and_then(|v| v.as_str()) == Some("error")).then(|| {
        value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error")
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_png_or_jpeg_picture_becomes_a_data_url() {
        let ok = serde_json::json!({
            "type": "avatar_picture", "request_id": 1, "hash": "h",
            "content_type": "image/png", "image": "AAAA"
        });
        assert_eq!(picture_of(&ok), Some(("image/png".into(), "AAAA".into())));
        let svg = serde_json::json!({
            "type": "avatar_picture", "content_type": "image/svg+xml", "image": "AAAA"
        });
        assert_eq!(picture_of(&svg), None);
        let err = serde_json::json!({ "type": "error", "message": "[unavailable] gone" });
        assert_eq!(picture_of(&err), None);
        assert_eq!(error_of(&err).as_deref(), Some("[unavailable] gone"));
    }
}
