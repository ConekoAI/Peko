//! Tauri command surface for the sidecar supervisor (ADR-043).
//!
//! These are the public commands the frontend uses to query engine
//! state and restart it by hand. The `engine_status` command is intentionally
//! cheap — a clone of an `Arc<Mutex<Inner>>` snapshot — so the UI
//! can poll it on a tight cadence.

use crate::sidecar::{self, EngineState};

/// Idempotent status snapshot: the supervisor's `EngineState`, which
/// drives the UI's status badge and banners.
#[tauri::command]
pub fn engine_status() -> EngineState {
    let app = crate::sidecar::current_app_handle()
        .expect("engine_status invoked before supervisor install");
    sidecar::get(&app).state()
}

/// Manual restart, for the engine failure card. The frontend
/// should not call this in normal operation — the supervisor
/// auto-restarts on unexpected exit and the user closes the app
/// to fully cycle the engine. This recovers from a `Failed` state
/// without quitting.
#[tauri::command]
pub async fn engine_restart() -> Result<u32, String> {
    let app = crate::sidecar::current_app_handle()
        .expect("engine_restart invoked before supervisor install");
    sidecar::get(&app)
        .restart()
        .await
        .map_err(|e| e.to_string())
}
