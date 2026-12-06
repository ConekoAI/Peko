//! Tools this computer lends the owner's pekos on their other computers
//! (runtime ADR-145): what is lent, calls waiting for the person here,
//! and what the owner's other computers lend the pekos here.

async fn client() -> Result<crate::ipc::IpcClient, String> {
    crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))
}

fn body<E: std::fmt::Display>(
    value: Result<serde_json::Value, E>,
) -> Result<serde_json::Value, String> {
    let value = value.map_err(|e| format!("{e}"))?;
    if value.get("type").and_then(|t| t.as_str()) == Some("error") {
        let message = value
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("refused");
        return Err(
            match message.strip_prefix('[').and_then(|m| m.split_once("] ")) {
                Some((_, rest)) => rest.to_string(),
                None => message.to_string(),
            },
        );
    }
    Ok(value
        .get("body")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// What this computer lends, and what is lent to the pekos here.
#[tauri::command]
pub async fn lending_list(log: Option<u32>) -> Result<serde_json::Value, String> {
    body(client().await?.lending_list(log).await)
}

/// Lend tools here to one of the owner's pekos on another computer.
#[tauri::command]
pub async fn lending_set(
    peko: String,
    on: Option<String>,
    tools: Vec<String>,
    roots: Vec<String>,
    ask_tools: Vec<String>,
) -> Result<serde_json::Value, String> {
    body(
        client()
            .await?
            .lending_set(&peko, on.as_deref(), &tools, &roots, &ask_tools)
            .await,
    )
}

/// Take lending back, here or on another of the owner's computers.
#[tauri::command]
pub async fn lending_withdraw(
    computer: Option<String>,
    peko: Option<String>,
) -> Result<serde_json::Value, String> {
    body(
        client()
            .await?
            .lending_withdraw(computer.as_deref(), peko.as_deref())
            .await,
    )
}

/// Allow or refuse a lent call waiting for the person here.
#[tauri::command]
pub async fn lending_decide(call_id: String, allow: bool) -> Result<serde_json::Value, String> {
    body(client().await?.lending_decide(&call_id, allow).await)
}
