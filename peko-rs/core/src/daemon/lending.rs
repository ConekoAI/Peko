//! The engine's side of ADR-145: what the lending service needs from the
//! runtime (the account's computers, the pekos here, this computer's own
//! dispatcher), and its installation.

use std::sync::Arc;

use async_trait::async_trait;

use crate::daemon::state::AppState;
use crate::lending::{LendingEnv, LendingService};

struct Env {
    state: AppState,
}

#[async_trait]
impl LendingEnv for Env {
    async fn own_computers(&self) -> Option<Vec<(String, Option<String>)>> {
        self.state.device_sync().own_computers().await
    }

    async fn hosted_peko(&self, peko: &str) -> Option<String> {
        let principal = self.state.principal_manager().find_by_did(peko).await?;
        let name = principal.config.read().await.name.clone();
        Some(name)
    }

    async fn peko_key(&self, id: &str) -> Option<String> {
        let principal = self
            .state
            .principal_manager()
            .get(peko_subject::PrincipalId(id.to_string()))
            .await?;
        let did = principal.config.read().await.did.clone();
        did.map(|d| d.0)
    }

    async fn hosted_pekos(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for principal in self.state.principal_manager().list_all().await {
            let config = principal.config.read().await;
            if let Some(did) = config.did.as_ref() {
                out.push((did.0.clone(), config.name.clone()));
            }
        }
        out
    }

    async fn run_here(
        &self,
        call: peko_engine::tooling::ToolCallSpec,
    ) -> (String, serde_json::Value, bool) {
        match self
            .state
            .tool_runtime
            .tooling()
            .dispatcher()
            .execute(call)
            .await
        {
            Ok(done) => done,
            Err(e) => {
                let text = format!("Error: {e:#}");
                (text.clone(), serde_json::Value::String(text), false)
            }
        }
    }
}

/// Install the service for this engine and start its offers.
pub(crate) fn install(state: &AppState) {
    let service = Arc::new(LendingService::new(
        state.runtime_identity.runtime_did.clone(),
        Arc::clone(&state.runtime_signing_key),
        state.runtime_metadata.display_name.clone(),
        &state.path_resolver.runtime_dir(),
        state.tunnel_handle_slot(),
        Arc::new(Env {
            state: state.clone(),
        }),
    ));
    crate::lending::install(Arc::clone(&service));
    service.start();
}
