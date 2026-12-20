//! ADR-160. A single native stream. Its Tauri channel belongs to exactly
//! one invocation, so an old socket cannot emit into a new account's UI.
use crate::{clients::hub_auth, state::AppState};
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use std::{sync::Mutex, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig, Message},
};

struct Session {
    id: String,
    commands: mpsc::Sender<String>,
    _cancel: tokio::sync::oneshot::Sender<()>,
}
static CURRENT: Mutex<Option<Session>> = Mutex::new(None);

pub(super) fn stop() {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).take();
}

#[tauri::command]
pub fn community_live_send(id: String, frame: Option<Value>) -> Result<(), String> {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_ref().filter(|s| s.id == id) else {
        return Err("Stream ended".into());
    };
    let Some(frame) = frame else {
        current.take();
        return Ok(());
    };
    let text = frame.to_string();
    if text.len() > 65536 || session.commands.try_send(text).is_err() {
        current.take();
        return Err("Stream busy".into());
    }
    Ok(())
}

fn endpoint(hub: &str) -> Option<reqwest::Url> {
    let mut url = super::hub_http::hub_url(hub, "/v1/live").ok()?;
    let scheme = match (url.scheme(), url.host_str()?) {
        ("https", _) => "wss",
        ("http", "localhost" | "127.0.0.1" | "[::1]") => "ws",
        _ => return None,
    };
    url.set_scheme(scheme).ok()?;
    Some(url)
}

#[tauri::command]
pub async fn community_live(
    state: tauri::State<'_, AppState>,
    hub: String,
    account: Option<String>,
    id: String,
    events: tauri::ipc::Channel<Value>,
) -> Result<(), String> {
    let (commands, rx) = mpsc::channel(128);
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    CURRENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(Session {
            id: id.clone(),
            commands,
            _cancel: cancel,
        });
    tokio::select! {
        _ = cancelled => {},
        _ = relay(&state.http, &hub, account.as_deref(), events, rx) => {},
    }
    let _ = community_live_send(id, None);
    Ok(())
}

async fn relay(
    http: &reqwest::Client,
    hub: &str,
    account: Option<&str>,
    events: tauri::ipc::Channel<Value>,
    mut rx: mpsc::Receiver<String>,
) -> Option<()> {
    let connect = async {
        // The desktop graph enables both providers. Use the HTTP client's
        // default when the application has not selected one already.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let mut request = endpoint(hub)?.as_str().into_client_request().ok()?;
        if account.is_some() {
            let token = hub_auth::access_token(http, hub).await?;
            request
                .headers_mut()
                .insert("Authorization", format!("Bearer {token}").parse().ok()?);
        }
        let config = WebSocketConfig::default().max_message_size(Some(1024 * 1024));
        let (mut socket, _) = connect_async_with_config(request, Some(config), true)
            .await
            .ok()?;
        let Message::Text(text) = socket.next().await?.ok()? else {
            return None;
        };
        let ready: Value = serde_json::from_str(&text).ok()?;
        if ready["type"] != "ready" || ready.get("account")? != &serde_json::json!(account) {
            return None;
        }
        events.send(ready).ok()?;
        Some(socket)
    };
    let mut socket = timeout(Duration::from_secs(15), connect).await.ok()??;
    loop {
        tokio::select! {
            frame = rx.recv() => {
                timeout(Duration::from_secs(10), socket.send(Message::Text(frame?.into()))).await.ok()?.ok()?;
            }
            message = timeout(Duration::from_secs(95), socket.next()) => {
                match message.ok()??.ok()? {
                    Message::Text(data) => events.send(serde_json::from_str(&data).ok()?).ok()?,
                    Message::Close(_) => return None::<()>,
                    Message::Ping(_) => socket.flush().await.ok()?,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn native_stream_forwards_pages_only_after_a_matching_handshake() {
        for authorized in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut server = tokio_tungstenite::accept_async(socket).await.unwrap();
                let ready = serde_json::json!({"type":"ready","account": if authorized { None } else { Some("foreign") }});
                server.send(Message::text(ready.to_string())).await.unwrap();
                if authorized {
                    let command = server.next().await.unwrap().unwrap();
                    assert_eq!(command.to_text().unwrap(), r#"{"type":"unwatch"}"#);
                    server
                        .send(Message::text(r#"{"type":"page","revision":3}"#))
                        .await
                        .unwrap();
                    server.close(None).await.unwrap();
                }
            });
            let (tx, rx) = mpsc::channel(1);
            tx.send(r#"{"type":"unwatch"}"#.to_string()).await.unwrap();
            let (output, mut received) = mpsc::unbounded_channel();
            let channel = tauri::ipc::Channel::new(move |body| {
                output.send(body.deserialize::<Value>().unwrap()).unwrap();
                Ok(())
            });
            timeout(
                Duration::from_secs(5),
                relay(&reqwest::Client::new(), &origin, None, channel, rx),
            )
            .await
            .unwrap();
            server.await.unwrap();
            if authorized {
                assert_eq!(received.recv().await.unwrap()["type"], "ready");
                assert_eq!(received.recv().await.unwrap()["revision"], 3);
            }
            assert!(received.recv().await.is_none());
        }
    }

    #[test]
    fn live_uses_the_api_origin_and_never_downgrades_remote_hubs() {
        assert_eq!(
            endpoint("https://pekohub.ai/c/a").unwrap().as_str(),
            "wss://api.pekohub.ai/v1/live"
        );
        assert_eq!(
            endpoint("http://localhost:3000").unwrap().as_str(),
            "ws://localhost:3000/v1/live"
        );
        assert!(endpoint("http://example.org").is_none());
        assert!(endpoint("file:///v1/live").is_none());
    }
}
