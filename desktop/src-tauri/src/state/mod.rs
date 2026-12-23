//! Shared application state: the clients for pekos on other computers,
//! and which transport reaches a given peko.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::clients::hub_remote_client::HubRemoteClient;

/// Global application state shared across Tauri commands.
pub struct AppState {
    /// PR #5: shared HTTP client used to build new HubRemoteClient
    /// instances. Re-using a single client keeps the connection pool
    /// warm and matches the rest of the desktop's HTTP surface.
    pub http: reqwest::Client,
    /// PR #5: HubRemoteClient instances keyed by `hub:<hub_url>` so
    /// `resolve_runtime` can hand a clone to any IPC command without
    /// rebuilding the client per request.
    /// One client per remote peko, keyed by `(hub runtime id, peko name)`:
    /// a client is bound to one peko, so a hub with two of yours needs two.
    pub hub_remotes: RwLock<HashMap<(String, String), Arc<HubRemoteClient>>>,
}

/// Resolved transport for a principal command. Returned by
/// [`AppState::resolve_runtime`] so commands can branch on the
/// transport without re-implementing the routing logic. PR #3 only
/// fills the `Local` arm; PR #5 adds `HubRemote` for principals that
/// live behind a pekohub URL.
#[derive(Clone)]
pub(crate) enum ResolvedRuntime {
    /// Local IPC client. The arced handle is dropped after the
    /// command finishes — `IpcClient::new()` is the existing pattern.
    Local,
    /// Remote principal reachable via pekohub HTTPS + SSE. Carries an
    /// `Arc<HubRemoteClient>` so commands can reach its DM
    /// without resolving the peko again.
    HubRemote(Arc<HubRemoteClient>),
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            hub_remotes: RwLock::new(HashMap::new()),
        }
    }

    /// PR #5: register a `HubRemoteClient` for a `hub:<hub_url>` id.
    /// Subsequent calls to `resolve_runtime` with that id return
    /// `ResolvedRuntime::HubRemote(client.clone())`.
    pub async fn register_hub_remote(&self, client: HubRemoteClient) -> Arc<HubRemoteClient> {
        let arc = Arc::new(client);
        let key = (arc.runtime_id.clone(), arc.principal_name.clone());
        self.hub_remotes.write().await.insert(key, arc.clone());
        arc
    }

    /// PR #5: drop a registered `HubRemoteClient`. Called when the
    /// user removes the principal from the sidebar (PR #4).
    pub async fn unregister_hub_remote(
        &self,
        runtime_id: &str,
        principal_name: &str,
    ) -> Option<Arc<HubRemoteClient>> {
        self.hub_remotes
            .write()
            .await
            .remove(&(runtime_id.to_string(), principal_name.to_string()))
    }

    /// Resolve the transport for one peko. A `hub:<url>` id resolves to
    /// that peko's `HubRemoteClient`; when none is registered yet (the
    /// app restarted since the peko was added), it is rebuilt from the
    /// saved remote-peko records. Before, a restart left none registered
    /// and messages to a remote peko went to the local engine.
    pub(crate) async fn resolve_peko_runtime(
        &self,
        runtime_id: Option<&str>,
        principal_name: &str,
    ) -> ResolvedRuntime {
        let id = runtime_id.unwrap_or("local");
        if id == "local" || !id.starts_with("hub:") {
            return self.resolve_runtime(runtime_id).await;
        }
        let key = (id.to_string(), principal_name.to_string());
        if let Some(client) = self.hub_remotes.read().await.get(&key).cloned() {
            return ResolvedRuntime::HubRemote(client);
        }
        let saved = crate::storage::remote_principals::read_all().unwrap_or_default();
        let record = saved.into_iter().find(|r| {
            r.principal_name == principal_name
                && format!("hub:{}", r.hub_url.trim_end_matches('/')) == id
        });
        match record {
            Some(r) => ResolvedRuntime::HubRemote(
                self.register_hub_remote(
                    HubRemoteClient::new(
                        r.hub_url,
                        r.owner,
                        r.principal_name,
                        r.invite_token,
                        self.http.clone(),
                    )
                    .with_hub_id(r.hub_id),
                )
                .await,
            ),
            None => self.resolve_runtime(runtime_id).await,
        }
    }

    /// Resolve a `runtime_id` to a transport. `None` / `Some("local")`
    /// both resolve to the local IPC client. Any `hub:<hub_url>` id
    /// resolves to the registered `HubRemoteClient` if one is present;
    /// otherwise we fall back to `Local` and let the IPC command
    /// surface the missing-principal error to the user.
    pub(crate) async fn resolve_runtime(&self, runtime_id: Option<&str>) -> ResolvedRuntime {
        let id = runtime_id.unwrap_or("local");
        if id == "local" {
            return ResolvedRuntime::Local;
        }
        // PR #5: hub:<url> ids return the registered HubRemoteClient.
        // Unknown ids fall through to Local so the IPC layer returns
        // its existing "daemon unreachable" error path rather than
        // a Tauri-level 500 — this matches the PR #3 contract that
        // every `runtime_id` is addressable.
        if let Some(client) = self
            .hub_remotes
            .read()
            .await
            .iter()
            .find(|((runtime, _), _)| runtime == id)
            .map(|(_, client)| client.clone())
        {
            return ResolvedRuntime::HubRemote(client);
        }
        ResolvedRuntime::Local
    }
}

#[cfg(test)]
mod hub_remote_tests {
    use super::*;

    /// The app makes it on the main thread, outside any async runtime.
    #[test]
    fn the_state_needs_no_async_runtime() {
        AppState::new();
    }

    /// Two pekos from one hub each keep their own client; before, the
    /// second replaced the first and its messages went to the wrong peko.
    #[tokio::test]
    async fn two_pekos_on_one_hub_resolve_to_their_own_clients() {
        let state = AppState::new();
        for name in ["remy", "nova"] {
            state
                .register_hub_remote(HubRemoteClient::new(
                    "http://localhost:3000".into(),
                    "tester".into(),
                    name.into(),
                    None,
                    reqwest::Client::new(),
                ))
                .await;
        }
        for name in ["remy", "nova"] {
            match state
                .resolve_peko_runtime(Some("hub:http://localhost:3000"), name)
                .await
            {
                ResolvedRuntime::HubRemote(client) => assert_eq!(client.principal_name, name),
                _ => panic!("{name} should resolve to its hub client"),
            }
        }
        assert!(matches!(
            state.resolve_peko_runtime(Some("local"), "remy").await,
            ResolvedRuntime::Local
        ));
    }
}
