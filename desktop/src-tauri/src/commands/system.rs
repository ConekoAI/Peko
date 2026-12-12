use serde::{Deserialize, Serialize};
use tauri::State;

use crate::state::AppState;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct SystemStatus {
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub uptime_secs: u64,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub runtime_id: String,
}

/// The folder the engine keeps pekos, models, and keys in
/// (`crate::home::peko_home`).
#[tauri::command]
pub fn peko_home_dir() -> Result<String, String> {
    peko_home()
        .map(|p| p.display().to_string())
        .ok_or_else(|| "could not determine the peko folder".to_string())
}

/// [`peko_home_dir`] as a path, for commands that confine file access
/// to the engine's folder.
pub(crate) fn peko_home() -> Option<std::path::PathBuf> {
    crate::home::peko_home()
}

#[tauri::command]
pub async fn system_status(
    state: State<'_, AppState>,
    runtime_id: Option<String>,
) -> Result<SystemStatus, String> {
    let rid = runtime_id.unwrap_or_else(|| "local".to_string());
    let runtime = state
        .get_runtime(&rid)
        .await
        .ok_or_else(|| format!("Runtime '{}' not found", rid))?;

    match runtime.connection_type {
        crate::state::RuntimeConnectionType::Local => {
            let client = crate::ipc::IpcClient::new()
                .await
                .map_err(|e| e.to_string())?;
            let value = client.system_status().await.map_err(|e| e.to_string())?;
            Ok(SystemStatus {
                version: value
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                platform: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                uptime_secs: value
                    .get("uptime_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                memory_used_mb: value
                    .get("memory_used_mb")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                memory_total_mb: value
                    .get("memory_total_mb")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                runtime_id: rid,
            })
        }
        crate::state::RuntimeConnectionType::Remote => {
            let value = state
                .pekohub_client
                .system_status(&rid)
                .await
                .map_err(|e| e.to_string())?;
            Ok(SystemStatus {
                version: value
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                platform: value
                    .get("platform")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                arch: value
                    .get("arch")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                uptime_secs: value
                    .get("uptime_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                memory_used_mb: value
                    .get("memory_used_mb")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                memory_total_mb: value
                    .get("memory_total_mb")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                runtime_id: rid,
            })
        }
    }
}
